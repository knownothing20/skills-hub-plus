use super::*;
use serde_json::json;

fn fixture(local: &Path, app: &str, account: &str, agent: &str) -> LogFile {
    let rule = default_tool_adapters()
        .into_iter()
        .find(|adapter| adapter.display_name == app)
        .unwrap()
        .instance_rule
        .unwrap();
    let skills = local
        .join(rule.base_relative)
        .join(account)
        .join(rule.skills_suffix);
    let session = skills.parent().unwrap().join(".sessions/private-session");
    let path = session
        .join("agents")
        .join(agent)
        .join("system/trajectory.jsonl");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    LogFile {
        account: account.to_owned(),
        skills,
        session,
        path,
    }
}

fn request(path: &Path, id: &str) -> Value {
    json!({"id":id,"type":"function","function":{
        "name":"Read","arguments":json!({"file_path":path}).to_string()
    }})
}

fn line(calls: &[Value]) -> String {
    json!({"role":"assistant","content":"private-body","tool_calls":calls}).to_string()
}

#[test]
fn extracts_only_requested_user_skills_in_the_same_account() {
    let dir = tempfile::tempdir().unwrap();
    let local = dir.path().canonicalize().unwrap();
    let first = fixture(&local, "Doubao Work", "Profile 4", "a");
    let second = fixture(&local, "Doubao Work", "Profile 5", "b");
    let other = fixture(&local, "Doubao", "Default", "c");
    let ignored = fixture(&local, "Doubao", "Profile X", "a");
    let skill = first.skills.join("sample/SKILL.md");
    let valid = request(&skill, "private-id");
    let mut wrong_tool = request(&skill, "wrong-tool");
    wrong_tool["function"]["name"] = json!("Write");
    let wrong_role = json!({"role":"user","tool_calls":[request(&skill,"user")]});
    let calls = [
        valid.clone(),
        valid.clone(),
        wrong_tool,
        request(&second.skills.join("cross/SKILL.md"), "cross"),
        request(
            &first
                .skills
                .with_file_name(".skills")
                .join("builtin/SKILL.md"),
            "builtin",
        ),
        request(&first.skills.join("nested/child/SKILL.md"), "nested"),
        request(&first.skills.join("../SKILL.md"), "parent"),
        request(Path::new(".user_skills/sample/SKILL.md"), "relative"),
        request(&first.skills.join("sample/README.md"), "other"),
    ];
    fs::write(
        &first.path,
        format!("bad json\n{wrong_role}\n{}", line(&calls)),
    )
    .unwrap();
    fs::write(
        fixture(&local, "Doubao Work", "Profile 4", "mirror").path,
        line(&[valid]),
    )
    .unwrap();
    for log in [&second, &other, &ignored] {
        let path = log.skills.join("sample/SKILL.md");
        fs::write(&log.path, line(&[request(&path, "private-id")])).unwrap();
    }
    let mut cache = Connection::open_in_memory().unwrap();
    for _ in 0..2 {
        let (sources, hints) = collect(&local, &mut cache).unwrap();
        assert_eq!(sources.len(), 2);
        assert!(sources
            .iter()
            .all(|s| s.state == "partial" && s.oldest_at.is_none()));
        assert_eq!(hints.len(), 3);
        assert!(hints.iter().all(|h| h.name == "sample" && h.reads == 1));
        assert_eq!(hints[0].account, "Profile 4");
        assert_eq!(hints[1].account, "Profile 5");
        assert_eq!(hints[2].account, "Default");
    }
    let data: String = cache
        .query_row(
            "SELECT group_concat(requests) FROM profile_files",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(!data.contains("private-") && !data.contains("SKILL.md"));
    let mut remaining = 0;
    assert_eq!(
        requests(&cache, "Doubao Work", &first, &mut remaining)
            .unwrap()
            .1
            .len(),
        1
    );
    fs::write(
        &first.path,
        line(&[request(&skill, "new"), request(&skill, "second")]),
    )
    .unwrap();
    assert!(requests(&cache, "Doubao Work", &first, &mut remaining).is_err());
    let (_, hints) = collect(&local, &mut cache).unwrap();
    assert_eq!(hints[0].reads, 3);
    fs::remove_file(first.path).unwrap();
    assert_eq!(collect(&local, &mut cache).unwrap().1[0].reads, 1);
}

#[test]
fn unsupported_and_oversized_logs_do_not_block_other_sources() {
    let dir = tempfile::tempdir().unwrap();
    let local = dir.path().canonicalize().unwrap();
    let mut cache = Connection::open_in_memory().unwrap();
    let (sources, _) = collect(&local, &mut cache).unwrap();
    assert!(sources.iter().all(|s| s.state == "unavailable"));
    let unknown = fixture(&local, "Doubao Work", "Default", "a");
    let other = fixture(&local, "Doubao", "Default", "a");
    fs::write(&unknown.path, r#"{"unexpected":true}"#).unwrap();
    fs::write(
        &other.path,
        line(&[request(&other.skills.join("ok/SKILL.md"), "one")]),
    )
    .unwrap();
    let (sources, hints) = collect(&local, &mut cache).unwrap();
    assert_eq!(sources[0].state, "unsupported");
    assert_eq!(hints.len(), 1);
    fs::File::create(&unknown.path)
        .unwrap()
        .set_len(MAX_FILE_BYTES + 1)
        .unwrap();
    let (sources, hints) = collect(&local, &mut cache).unwrap();
    assert!(sources[0].has_more);
    assert_eq!(sources[1].state, "partial");
    assert_eq!(hints.len(), 1);
}

#[cfg(unix)]
#[test]
fn ignores_redirected_directories_and_files() {
    let dir = tempfile::tempdir().unwrap();
    let local = dir.path().canonicalize().unwrap();
    let log = fixture(&local, "Doubao", "Default", "a");
    let outside = local.join("outside");
    fs::write(
        &outside,
        line(&[request(&log.skills.join("ok/SKILL.md"), "one")]),
    )
    .unwrap();
    std::os::unix::fs::symlink(&outside, &log.path).unwrap();
    let mut cache = Connection::open_in_memory().unwrap();
    assert!(collect(&local, &mut cache).unwrap().1.is_empty());
    fs::remove_file(&log.path).unwrap();
    fs::copy(&outside, &log.path).unwrap();
    let agents = log.session.join("agents");
    let redirected = local.join("redirected");
    fs::rename(&agents, &redirected).unwrap();
    std::os::unix::fs::symlink(redirected, agents).unwrap();
    assert!(collect(&local, &mut cache).unwrap().1.is_empty());
}
