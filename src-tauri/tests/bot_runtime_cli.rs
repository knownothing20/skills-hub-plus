//! Actual process boundary, including stdout and exit status. Only the child
//! gets a synthetic HOME (Windows known folders do not honor that override).
#![cfg(target_os = "linux")]

use anyhow::Result;
use app_lib::core::skill_store::SkillStore;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

fn cli(home: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_skills-hub-cli"));
    cmd.current_dir(home)
        .env("HOME", home)
        .env("XDG_DATA_HOME", home)
        .env("XDG_CONFIG_HOME", home)
        .arg("--db")
        .arg(home.join("hub.db"));
    cmd
}

fn files(home: &Path) -> Result<BTreeMap<PathBuf, Vec<u8>>> {
    let mut tree = BTreeMap::new();
    for entry in walkdir::WalkDir::new(home) {
        let entry = entry?;
        if entry.file_type().is_file() {
            tree.insert(entry.path().to_owned(), fs::read(entry.path())?);
        }
    }
    Ok(tree)
}

#[test]
fn bot_runtime_manifest_wire_contract() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path();
    let fixtures =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../docs/contracts/bot-runtime-manifest-v1");
    let expected: Value = serde_json::from_slice(&fs::read(fixtures.join("success.json"))?)?;
    let denials: Vec<Value> = serde_json::from_slice(&fs::read(fixtures.join("rejections.json"))?)?;
    let root = home.join(".orca/bots");
    for folder in ["bot", "bot-2"] {
        fs::create_dir_all(root.join(folder).join("skills"))?;
        let cfg = Path::new(folder).join("bot.json");
        fs::copy(fixtures.join(&cfg), root.join(&cfg))?;
    }
    let bytes = fs::read(fixtures.join("bot/skills/demo/SKILL.md"))?;
    let central = home.join("library");
    fs::create_dir_all(central.join("demo"))?;
    fs::write(central.join("demo/SKILL.md"), &bytes)?;
    let old = home.join(".config/opencode/skills/demo");
    fs::create_dir_all(&old)?;
    fs::copy(
        fixtures.join("public/skills/demo/SKILL.md"),
        old.join("SKILL.md"),
    )?;
    let store = SkillStore::new(home.join("hub.db"));
    store.ensure_schema()?;
    store.set_setting("central_repo_path", central.to_str().unwrap())?;
    assert!(cli(home)
        .args(["register", "demo"])
        .output()?
        .status
        .success());
    let skill = store.list_skills()?.remove(0);
    store.replace_skill_baseline(
        &skill.id,
        &[(
            "SKILL.md".into(),
            format!("{:x}", Sha256::digest(&bytes)),
            bytes.len() as i64,
        )],
    )?;

    let status = cli(home).arg("bot-status").output()?;
    assert!(status.status.success());
    let view: Value = serde_json::from_slice(&status.stdout)?;
    let matching: Vec<_> = view["bots"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|bot| {
            bot["provider"] == expected["app"]
                && bot["folder"] == expected["folder"]
                && bot["engine"] == expected["engine"]
                && bot["manual"].as_bool() == Some(false)
                && bot["native"].as_bool() == Some(true)
        })
        .collect();
    assert_eq!(matching.len(), 1);
    let key = matching[0]["key"].as_str().unwrap();
    assert_eq!(expected["botKey"], key);
    let mut child = cli(home)
        .arg("bot-configure")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let change = json!({"scope":"bot","key":key,"revision":view["revision"],
        "rules":{"include":[skill.id],"exclude":[],"follow":false}});
    child
        .stdin
        .take()
        .unwrap()
        .write_all(change.to_string().as_bytes())?;
    assert!(child.wait_with_output()?.status.success());

    let entry = root.join("bot/skills/demo/SKILL.md");
    assert_eq!(fs::read(&entry)?, bytes);
    let before = files(home)?;
    let output = cli(home)
        .args(["bot-runtime-manifest", "--app", "Orca", "--bot", key])
        .output()?;
    assert!(output.status.success());
    assert_eq!(serde_json::from_slice::<Value>(&output.stdout)?, expected);
    assert_eq!(files(home)?, before);

    // Same Bot after a model switch, engine switch and return. An old
    // engine-local entry must not compete even when its name matches.
    let nested = root.join("bot/.opencode/skills/demo");
    fs::create_dir_all(&nested)?;
    fs::copy(old.join("SKILL.md"), nested.join("SKILL.md"))?;
    let cfg = root.join("bot/bot.json");
    let mut identity: Value = serde_json::from_slice(&fs::read(&cfg)?)?;
    for engine in ["opencode2", "codex", "mock-engine", "opencode2"] {
        identity["agent"] = json!(engine);
        identity["model"] = json!("mock-b");
        fs::write(&cfg, serde_json::to_vec(&identity)?)?;
        let before = files(home)?;
        let out = cli(home)
            .args(["bot-runtime-manifest", "--app", "Orca", "--bot", key])
            .output()?;
        assert!(out.status.success());
        let mut current = expected.clone();
        current["engine"] = json!(engine);
        assert_eq!(serde_json::from_slice::<Value>(&out.stdout)?, current);
        assert_eq!(files(home)?, before);
    }

    for case in denials {
        if let Some(path) = case["replaceEntry"].as_str() {
            fs::copy(fixtures.join(path), &entry)?;
        }
        let before = files(home)?;
        let args = case["args"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s.as_str().unwrap());
        let out = cli(home).arg("bot-runtime-manifest").args(args).output()?;
        assert_eq!(out.status.code(), Some(1), "{case}");
        assert!(out.stdout.is_empty(), "{case}");
        assert!(std::str::from_utf8(&out.stderr)?.contains("BOT_RUNTIME_MANIFEST_UNAVAILABLE"));
        assert_eq!(files(home)?, before);
    }
    Ok(())
}
