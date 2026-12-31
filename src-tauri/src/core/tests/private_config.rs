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

fn view(store: &SkillStore) -> serde_json::Value {
    serde_json::to_value(private_config(store, "s").unwrap()).unwrap()
}

fn state(view: &serde_json::Value, tool: &str) -> serde_json::Value {
    let rows = view["targets"].as_array().unwrap();
    rows.iter().find(|r| r["tool"] == tool).unwrap()["state"].clone()
}

#[test]
fn suggests_from_existing_copies_and_never_reads_keys() -> Result<()> {
    let (temp, store, _) = fixture();
    let home = temp.path();
    let (codex, other, bot) = (
        home.join("a/remote"),
        home.join("b/remote"),
        home.join("c/remote"),
    );
    for dir in [&codex, &other, &bot] {
        fs::create_dir_all(dir.join(FOLDER))?;
    }
    target(&store, "a", "codex", &codex);
    target(&store, "b", "workbuddy", &other);
    target(&store, "c", BOT_TOOL, &bot);
    target(&store, "d", "cline", &home.join("gone"));
    let empty = view(&store);
    assert_eq!(empty["saved"], false);
    assert_eq!(empty["need"], serde_json::json!({"app":false,"bot":false}));
    assert_eq!(state(&empty, "codex"), "not_needed");
    let secret = "token-value-never-reported";
    fs::write(codex.join("local/connections.json"), secret)?;
    // Guides, templates, logs and empty files do not count as configured.
    fs::write(other.join("local/README.md"), "guide")?;
    fs::write(other.join("local/connections.json.example"), "{}")?;
    fs::write(other.join("local/agentport.log"), "log")?;
    fs::write(other.join("local/connections.json"), "")?;
    fs::create_dir_all(other.join("local/runtime"))?;
    let suggested = view(&store);
    assert_eq!(suggested["saved"], false);
    assert_eq!(
        suggested["need"],
        serde_json::json!({"app":true,"bot":false})
    );
    assert_eq!(state(&suggested, "codex"), "configured");
    assert_eq!(state(&suggested, "workbuddy"), "pending");
    assert_eq!(state(&suggested, BOT_TOOL), "not_needed");
    assert_eq!(state(&suggested, "cline"), "offline");
    assert!(!suggested.to_string().contains(secret));
    set_private_config(
        &store,
        "s",
        Need {
            app: false,
            bot: true,
        },
    )?;
    let saved = view(&store);
    assert_eq!(saved["saved"], true);
    assert_eq!(state(&saved, "codex"), "not_needed");
    assert_eq!(state(&saved, BOT_TOOL), "pending");
    assert_eq!(
        fs::read_to_string(codex.join("local/connections.json"))?,
        secret
    );
    assert!(bot.join("local").read_dir()?.next().is_none());
    Ok(())
}

#[test]
fn an_explicit_none_overrides_the_suggestion_and_unknown_skills_fail() -> Result<()> {
    let (temp, store, _) = fixture();
    let copy = temp.path().join("a/remote");
    fs::create_dir_all(copy.join(FOLDER))?;
    fs::write(copy.join("local/key.json"), "x")?;
    target(&store, "a", "codex", &copy);
    assert_eq!(view(&store)["need"]["app"], true);
    set_private_config(&store, "s", Need::default())?;
    let none = view(&store);
    assert_eq!(none["saved"], true);
    assert_eq!(none["need"], serde_json::json!({"app":false,"bot":false}));
    assert!(private_config(&store, "missing").is_err());
    assert!(set_private_config(&store, "missing", Need::default()).is_err());
    assert_eq!(view(&store)["saved"], true);
    Ok(())
}

#[cfg(unix)]
#[test]
fn linked_copies_are_not_reported_as_missing() -> Result<()> {
    let (temp, store, central) = fixture();
    let link = temp.path().join("app/remote");
    fs::create_dir_all(link.parent().unwrap())?;
    std::os::unix::fs::symlink(&central, &link)?;
    target(&store, "a", "codex", &link);
    set_private_config(
        &store,
        "s",
        Need {
            app: true,
            bot: false,
        },
    )?;
    assert_eq!(view(&store)["targets"][0]["state"], "linked");
    Ok(())
}
