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
fn object_arguments_and_dated_completions_are_scoped_to_the_requesting_profile() {
    let dir = tempfile::tempdir().unwrap();
    let local = dir.path().canonicalize().unwrap();
    let first = fixture(&local, "Doubao Work", "Profile 4", "a");
    let second = fixture(&local, "Doubao Work", "Profile 5", "b");
    let path = first.skills.join("sample/SKILL.md");
    let mut read = request(&path, "one");
    read["function"]["arguments"] = json!({"file_path":path});
    let mut load = request(&path, "two");
    load["function"]["name"] = json!("Skill");
    let calls = [
        read.clone(),
        load,
        request(&path, "three"),
        request(&path, "four"),
        request(&path, "five"),
        request(&path, "six"),
        request(&path, "seven"),
    ];
    let result = |id: &str, status: &str, timestamp: i64| json!({"role":"tool","tool_call_id":id,"status":status,"timestamp":timestamp});
    let rows = [
        result("one", "completed", 1700000000),
        result("two", "success", 1700000001000),
        result("three", "failed", 1700000002000),
        json!({"role":"tool","tool_call_id":"four","success":true}),
        json!({"role":"tool","tool_call_id":"five","timestamp":1700000000,"content":"private-body"}),
        result("six", "success", 9999999999999),
        result("unknown", "success", 1700000000),
    ];
    let mut data = line(&calls);
    for row in rows {
        data.push('\n');
        data.push_str(&row.to_string());
    }
    fs::write(&first.path, data).unwrap();
    fs::write(
        fixture(&local, "Doubao Work", "Profile 4", "mirror").path,
        line(&[read]),
    )
    .unwrap();
    let other = request(&second.skills.join("sample/SKILL.md"), "one");
    fs::write(&second.path, line(&[other])).unwrap();
    let mut cache = Connection::open_in_memory().unwrap();
    for _ in 0..2 {
        let (sources, hints, events) = collect(&local, &mut cache).unwrap();
        assert_eq!(sources[0].oldest_at, Some(1700000000000));
        assert_eq!(events.len(), 3);
        assert!(events
            .iter()
            .all(|e| e.account.as_deref() == Some("Profile 4")));
        for kind in ["read", "loaded", "failed"] {
            assert_eq!(events.iter().filter(|e| e.kind == kind).count(), 1);
        }
        assert_eq!(hints.len(), 2);
        assert_eq!(hints[0].reads, 4);
        assert_eq!(hints[1].reads, 1);
    }
}

#[test]
fn profile_tests_are_never_promoted_to_loads() {
    let dir = tempfile::tempdir().unwrap();
    let local = dir.path().canonicalize().unwrap();
    let log = fixture(&local, "Doubao Work", "Default", "a");
    let mut load = request(&log.skills.join("sample/SKILL.md"), "one");
    load["function"]["name"] = json!("load_skill");
    let mut test = load.clone();
    test["isTest"] = json!(true);
    let result = json!({"role":"tool","tool_call_id":"one","timestamp":1700000000,"success":true});
    fs::write(
        &log.path,
        format!("{}\n{}\n{result}", line(&[load]), line(&[test])),
    )
    .unwrap();
    let mut cache = Connection::open_in_memory().unwrap();
    let (_, hints, events) = collect(&local, &mut cache).unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].kind, "test");
    assert!(hints.is_empty());
}

#[test]
fn old_cache_and_conflicting_completions_cannot_promote_a_request() {
    let dir = tempfile::tempdir().unwrap();
    let local = dir.path().canonicalize().unwrap();
    let log = fixture(&local, "Doubao", "Default", "a");
    let call = request(&log.skills.join("sample/SKILL.md"), "one");
    let success = json!({"role":"tool","tool_call_id":"one","timestamp":1700000000,"success":true});
    let failure =
        json!({"role":"tool","tool_call_id":"one","timestamp":1700000000,"success":false});
    fs::write(
        &log.path,
        format!("{}\n{success}\n{failure}", line(&[call])),
    )
    .unwrap();
    let mut cache = Connection::open_in_memory().unwrap();
    collect(&local, &mut cache).unwrap();
    cache
        .execute(
            "UPDATE profile_files SET stamp=substr(stamp,4), requests='{}'",
            [],
        )
        .unwrap();
    let (_, hints, events) = collect(&local, &mut cache).unwrap();
    assert!(events.is_empty());
    assert_eq!(hints.len(), 1);
    assert_eq!(hints[0].reads, 1);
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
        let (sources, hints, events) = collect(&local, &mut cache).unwrap();
        assert_eq!(sources.len(), 2);
        assert!(sources
            .iter()
            .all(|s| s.state == "partial" && s.oldest_at.is_none()));
        assert!(events.is_empty());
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
            .requests
            .len(),
        1
    );
    fs::write(
        &first.path,
        line(&[request(&skill, "new"), request(&skill, "second")]),
    )
    .unwrap();
    assert!(requests(&cache, "Doubao Work", &first, &mut remaining).is_err());
    let (_, hints, _) = collect(&local, &mut cache).unwrap();
    assert_eq!(hints[0].reads, 3);
    fs::remove_file(first.path).unwrap();
    assert_eq!(collect(&local, &mut cache).unwrap().1[0].reads, 1);
}

#[test]
fn unsupported_and_oversized_logs_do_not_block_other_sources() {
    let dir = tempfile::tempdir().unwrap();
    let local = dir.path().canonicalize().unwrap();
    let mut cache = Connection::open_in_memory().unwrap();
    let (sources, _, _) = collect(&local, &mut cache).unwrap();
    assert!(sources.iter().all(|s| s.state == "unavailable"));
    let unknown = fixture(&local, "Doubao Work", "Default", "a");
    let other = fixture(&local, "Doubao", "Default", "a");
    fs::write(&unknown.path, r#"{"unexpected":true}"#).unwrap();
    fs::write(
        &other.path,
        line(&[request(&other.skills.join("ok/SKILL.md"), "one")]),
    )
    .unwrap();
    let (sources, hints, events) = collect(&local, &mut cache).unwrap();
    assert_eq!(sources[0].state, "unsupported");
    assert!(events.is_empty());
    assert_eq!(hints.len(), 1);
    fs::File::create(&unknown.path)
        .unwrap()
        .set_len(MAX_FILE_BYTES + 1)
        .unwrap();
    let (sources, hints, events) = collect(&local, &mut cache).unwrap();
    assert!(sources[0].has_more);
    assert_eq!(sources[1].state, "partial");
    assert!(events.is_empty());
    assert_eq!(hints.len(), 1);
}

#[test]
fn cross_file_results_match_only_the_same_profile_and_session() {
    let dir = tempfile::tempdir().unwrap();
    let local = dir.path().canonicalize().unwrap();
    let first = fixture(&local, "Doubao Work", "Profile 4", "b");
    let mirror = fixture(&local, "Doubao Work", "Profile 4", "a");
    let other = fixture(&local, "Doubao Work", "Profile 5", "a");
    for log in [&first, &other] {
        fs::write(
            &log.path,
            line(&[request(&log.skills.join("sample/SKILL.md"), "one")]),
        )
        .unwrap();
    }
    let outcome = json!({"role":"tool","tool_call_id":"one","timestamp":1700000000,"success":true});
    fs::write(&mirror.path, outcome.to_string()).unwrap();
    let mut cache = Connection::open_in_memory().unwrap();
    for _ in 0..2 {
        let (_, hints, events) = collect(&local, &mut cache).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].account.as_deref(), Some("Profile 4"));
        assert_eq!(hints.len(), 1);
        assert_eq!(hints[0].account, "Profile 5");
    }
    let mut conflicting = outcome.clone();
    conflicting["success"] = json!(false);
    fs::write(&mirror.path, format!("{outcome}\n{conflicting}")).unwrap();
    let (_, hints, events) = collect(&local, &mut cache).unwrap();
    assert!(events.is_empty());
    assert_eq!(hints.len(), 2);
    fs::remove_file(&mirror.path).unwrap();
    assert!(collect(&local, &mut cache).unwrap().2.is_empty());
}

#[test]
fn append_resumes_at_a_verified_boundary_and_rewrites_discard_old_calls() {
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    let local = dir.path().canonicalize().unwrap();
    let log = fixture(&local, "Doubao", "Default", "a");
    let call = request(&log.skills.join("sample/SKILL.md"), "one");
    let prefix = format!("{}\n{}\n", " ".repeat(ANCHOR_BYTES), line(&[call]));
    fs::write(&log.path, &prefix).unwrap();
    let mut cache = Connection::open_in_memory().unwrap();
    assert_eq!(collect(&local, &mut cache).unwrap().1.len(), 1);
    let result = json!({"role":"tool","tool_call_id":"one","timestamp":1700000000,"success":true});
    let mut file = fs::OpenOptions::new().append(true).open(&log.path).unwrap();
    writeln!(file, "{result}").unwrap();
    drop(file);
    let mut remaining = ANCHOR_BYTES as u64 + result.to_string().len() as u64 + 1;
    let index = requests(&cache, "Doubao", &log, &mut remaining).unwrap();
    assert_eq!(remaining, 0);
    assert_eq!(index.requests.len(), 1);
    assert_eq!(collect(&local, &mut cache).unwrap().2.len(), 1);
    fs::write(
        &log.path,
        format!("{}\n{result}\n", " ".repeat(prefix.len() + ANCHOR_BYTES)),
    )
    .unwrap();
    let (_, hints, events) = collect(&local, &mut cache).unwrap();
    assert!(events.is_empty() && hints.is_empty());
}

#[test]
fn oversized_logs_keep_only_complete_tail_records_and_report_partial_coverage() {
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    let local = dir.path().canonicalize().unwrap();
    let log = fixture(&local, "Doubao", "Default", "a");
    let mut file = fs::File::create(&log.path).unwrap();
    file.set_len(MAX_FILE_BYTES).unwrap();
    file.seek(SeekFrom::End(0)).unwrap();
    writeln!(file, "\n{}", " ".repeat(MAX_LINE + 1)).unwrap();
    writeln!(
        file,
        "\n{}",
        line(&[request(&log.skills.join("sample/SKILL.md"), "one")])
    )
    .unwrap();
    drop(file);
    let mut cache = Connection::open_in_memory().unwrap();
    for _ in 0..2 {
        let (sources, hints, events) = collect(&local, &mut cache).unwrap();
        assert!(sources[1].has_more);
        assert_eq!(hints.len(), 1);
        assert!(events.is_empty());
    }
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
