use super::*;
use serde_json::json;

#[test]
fn powershell_wrapper_keeps_only_an_unambiguous_read() {
    assert_eq!(
        command::read_path(
            "pwsh -Command 'Get-Content -LiteralPath ''C:/skills/demo/SKILL.md'' -Encoding UTF8'"
        )
        .and_then(entry_name),
        Some("demo")
    );
    assert_eq!(
        command::read_path("Get-Content 'C:/skills/demo/SKILL.md' -Tail 2; echo nope"),
        None
    );
    let input = r#""C:\Program Files\PowerShell\pwsh.exe" -Command 'Get-Content -Encoding utf8 -LiteralPath C:\test\skills\demo\SKILL.md'"#;
    assert_eq!(command::read_path(input).and_then(entry_name), Some("demo"));
    assert_eq!(
        command::read_path("pwsh -Command 'echo Get-Content skills/demo/SKILL.md'"),
        None
    );
}

#[test]
fn orca_uses_terminal_calls_and_explicit_source_markers() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(
        r#"CREATE TABLE journal_items(session_id, kind, payload_json, output_blob);
         CREATE TABLE agent_session_records(session_id, record_json);
         INSERT INTO agent_session_records VALUES
           ('s', '{"provider":"opencode2","launchDirectory":"/work"}');
         INSERT INTO journal_items VALUES ('s', 'tool-call', 'malformed', NULL);"#,
    )
    .unwrap();
    let output = "Native entry: sample 1.10.0 sha256=abc\nBase directory for this skill: file:///home/test/.orca/bots/bot-2/skills/sample";
    for (call, status, head) in [
        ("one", "completed", serde_json::to_string(output).unwrap()),
        ("two", "failed", output.to_owned()),
        ("three", "running", String::new()),
        (
            "four",
            "completed",
            format!(
                "---\n{}Base directory for this skill: /home/test/.config/opencode/skills/sample",
                "body\n".repeat(60)
            ),
        ),
    ] {
        let data = json!({"observedAt": 123, "body": {
            "callId": call, "name": "skill", "input": {"id": "sample"},
            "state": status, "output": {"head": head}
        }});
        db.execute(
            "INSERT INTO journal_items VALUES ('s','tool-call',?1,NULL)",
            [data.to_string()],
        )
        .unwrap();
    }
    let events = read(&db, Source::Orca, 0, 4).unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].kind, "loaded");
    assert_eq!(events[0].version.as_deref(), Some("1.10.0"));
    assert_eq!(events[0].origin, "native");
    assert_eq!(events[0].engine.as_deref(), Some("opencode2"));
    assert_eq!(events[0].provider_session, None);
    assert_eq!(events[0].directory.as_deref(), Some("/work"));
    assert_eq!(events[1].kind, "failed");
    assert_eq!(events[1].version, None);
    assert_eq!(events[1].origin, "unknown");
    let next = read(&db, Source::Orca, 4, 5).unwrap();
    assert_eq!(next.len(), 1);
    assert_eq!(next[0].origin, "global");
    assert_ne!(events[0].key, next[0].key);

    // A single-segment Zstandard frame containing one final raw block.
    let encoded = serde_json::to_string(output).unwrap();
    let size = u8::try_from(encoded.len()).unwrap();
    let mut blob = vec![1, 0x28, 0xb5, 0x2f, 0xfd, 0x20, size];
    blob.extend_from_slice(&((u32::from(size) << 3) | 1).to_le_bytes()[..3]);
    blob.extend_from_slice(encoded.as_bytes());
    db.execute(
        "UPDATE journal_items SET output_blob = ?1, payload_json = json_remove(payload_json, '$.body.output') WHERE rowid = 2",
        [blob],
    ).unwrap();
    let events = read(&db, Source::Orca, 1, 2).unwrap();
    assert_eq!(events[0].version.as_deref(), Some("1.10.0"));
    assert_eq!(events[0].origin, "native");
}

#[test]
fn opencode_distinguishes_reads_failures_and_orca_overlap() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(
        "CREATE TABLE part(session_id, time_created, time_updated, data);
         CREATE TABLE session(id, directory);
         INSERT INTO session VALUES ('s','/work'), ('bot','C:\\Users\\test\\.orca\\bots\\bot-2');",
    )
    .unwrap();
    for (session, tool, status, path) in [
        ("s", "skill", "completed", "/work/skills/sample/SKILL.md"),
        ("s", "skill", "error", "/work/skills/sample/SKILL.md"),
        ("s", "read", "completed", "/work/skills/sample/SKILL.md"),
        ("s", "read", "completed", "/work/skills/sample/notes.md"),
        ("bot", "skill", "completed", "/work/skills/sample/SKILL.md"),
    ] {
        let data = json!({"type":"tool", "tool":tool, "callID":format!("{tool}-{status}"),
            "state":{"status":status, "time":{"start":100,"end":200},
                "input":{"name":"sample", "filePath":path},
                "metadata":{"dir":"/home/test/.config/opencode/skills/sample"}}});
        db.execute(
            "INSERT INTO part VALUES (?1,10,20,?2)",
            rusqlite::params![session, data.to_string()],
        )
        .unwrap();
    }
    let events = read(&db, Source::OpenCode, 0, 5).unwrap();
    assert_eq!(events.len(), 4);
    assert_eq!(events[3].name, "sample");
    assert_eq!(events[0].provider_session.as_deref(), Some("s"));
    assert_eq!(events[3].provider_session.as_deref(), Some("bot"));
    assert_ne!(events[0].key, events[3].key);
    assert_eq!(events[0].at, 200);
    assert_eq!(events[0].origin, "global");
    assert_eq!(events[1].kind, "failed");
    assert_eq!(events[2].kind, "read");
    assert_eq!(events[2].name, "sample");
    assert_eq!(events[2].directory.as_deref(), Some("/work"));
}

#[test]
fn codex_only_accepts_successful_standalone_reads() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(
        "CREATE TABLE thread_items(thread_id, turn_id, item_id, created_at_ms,
          started_at_ms, completed_at_ms, item_type, item_json);",
    )
    .unwrap();
    for (index, command) in [
        "cat /work/skills/sample/SKILL.md",
        "sed -n '1,40p' skills/sample/SKILL.md",
        r#"Get-Content -LiteralPath "C:\Program Files\skills\sample\SKILL.md""#,
        "echo cat skills/sample/SKILL.md",
        "cat skills/sample/SKILL.md && echo done",
        "cat skills/sample/other/SKILL.md",
        "cat skills/sample/SKILL.md.bak",
        "cat skills/sample/SKILL.md",
        "type skills/sample/SKILL.md",
    ]
    .iter()
    .enumerate()
    {
        let data = json!({"command":command, "cwd":"/work", "status":"completed",
            "exitCode":if index == 7 { 1 } else { 0 }, "aggregatedOutput":"ignored"});
        db.execute(
            "INSERT INTO thread_items VALUES ('s','turn',?1,10,20,30,'commandExecution',?2)",
            rusqlite::params![index.to_string(), data.to_string()],
        )
        .unwrap();
    }
    let events = read(&db, Source::Codex, 0, 9).unwrap();
    assert_eq!(events.len(), 3);
    assert!(events
        .iter()
        .all(|event| event.kind == "read" && event.name == "sample"));
    assert_eq!(events[0].at, 30);
    assert_eq!(events[0].directory.as_deref(), Some("/work"));
    assert_ne!(events[0].key, events[1].key);
    assert!(read(&db, Source::Codex, 3, 9).unwrap().is_empty());
}

#[test]
fn literal_read_chains_are_bounded_to_actual_file_operands() {
    let command = r#""C:\Program Files\PowerShell\7\pwsh.exe" -NoLogo -NoProfile -NonInteractive -Command '$p = "C:\my tools\skills\alpha\SKILL.md"; Get-Content -LiteralPath $p -Encoding UTF8 -TotalCount 80 | Select-Object -Skip 2 -First 10; gc -Path skills/beta/SKILL.md,skills/alpha/SKILL.md -Raw'"#;
    let paths = command::read_paths(command);
    assert_eq!(
        command::read_paths(r#"$p="C:\skills\alpha\SKILL.md"; gc $p"#),
        [r#"C:\skills\alpha\SKILL.md"#]
    );
    assert_eq!(
        paths
            .iter()
            .filter_map(|path| entry_name(path))
            .collect::<Vec<_>>(),
        ["alpha", "beta", "alpha"]
    );
    assert_eq!(
        command::read_paths("bash -lc 'head -n 10 skills/a/SKILL.md && tail -5 skills/b/SKILL.md'"),
        ["skills/a/SKILL.md", "skills/b/SKILL.md"]
    );
    assert_eq!(
        command::read_paths("Test-Path skills/a/SKILL.md; Get-Content -ErrorAction Stop -LiteralPath skills/b/SKILL.md -Tail 3"),
        ["skills/b/SKILL.md"]
    );
    for invalid in [
        "echo 'Get-Content skills/fake/SKILL.md'",
        "python -c 'print(\"cat skills/fake/SKILL.md\")'",
        "if ($false) { Get-Content skills/fake/SKILL.md }",
        "pwsh -Command 'pwsh -Command \"cat skills/fake/SKILL.md\"'",
        "Get-Content -Path skills/fake/SKILL.md -ErrorAction SilentlyContinue",
        "Get-Content -Path skills/fake/SKILL.md -TotalCount 0",
        "Get-Content skills/fake/SKILL.md | Set-Content out.txt",
        "Get-Content skills/fake/SKILL.md > out.txt",
        "Get-Content skills/fake/SKILL.md; Remove-Item other.txt",
        "cat skills/fake/SKILL.md || cat skills/other/SKILL.md",
        "cat skills/fake/SKILL.md & cat skills/other/SKILL.md",
        "Get-Content $unbound",
        "Get-Content skills/fake/SKILL.md # mention",
        "Select-String -Pattern 'Get-Content skills/fake/SKILL.md' -Path notes.txt",
        "Get-Item skills/fake/SKILL.md",
        "rg 'cat skills/fake/SKILL.md' notes.txt",
        "Get-Content 'skills/fake/SKILL.md",
    ] {
        assert!(command::read_paths(invalid).is_empty(), "{invalid}");
    }
}

#[test]
fn codex_structured_reads_and_chains_do_not_double_count() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(
        "CREATE TABLE thread_items(thread_id, turn_id, item_id, created_at_ms,
         started_at_ms, completed_at_ms, item_type, item_json);",
    )
    .unwrap();
    let action = json!({"type":"read","name":"SKILL.md","path":"skills/alpha/SKILL.md"});
    let rows = [
        (
            "one",
            "commandExecution",
            json!({"status":"completed","exitCode":0,
            "command":"Get-Content skills/alpha/SKILL.md; gc skills/beta/SKILL.md; gc skills/alpha/SKILL.md",
            "commandActions":[action]}),
        ),
        (
            "two",
            "commandExecution",
            json!({"status":"completed","exitCode":0,
            "commandActions":[action,action,{"type":"search","path":"skills/fake/SKILL.md"}]}),
        ),
        (
            "three",
            "commandExecution",
            json!({"status":"completed","exitCode":0,
            "command":"echo skills/fake/SKILL.md", "commandActions":[action]}),
        ),
        (
            "four",
            "fileRead",
            json!({"status":"completed","path":"skills/beta/SKILL.md","isTest":true}),
        ),
        (
            "five",
            "fileRead",
            json!({"status":"failed","path":"skills/fake/SKILL.md"}),
        ),
        (
            "six",
            "commandExecution",
            json!({"status":"completed","exitCode":1,
            "command":"cat skills/fake/SKILL.md"}),
        ),
        (
            "seven",
            "commandExecution",
            json!({"status":"completed","exitCode":0,
            "command":"cat skills/alpha/SKILL.md","test":"true"}),
        ),
    ];
    for (id, kind, payload) in rows {
        db.execute(
            "INSERT INTO thread_items VALUES ('s','t',?1,10,20,30,?2,?3)",
            rusqlite::params![id, kind, payload.to_string()],
        )
        .unwrap();
    }
    let events = read(&db, Source::Codex, 0, 7).unwrap();
    assert_eq!(
        events
            .iter()
            .map(|e| (e.name.as_str(), e.kind))
            .collect::<Vec<_>>(),
        [
            ("alpha", "read"),
            ("beta", "read"),
            ("alpha", "read"),
            ("beta", "test"),
            ("alpha", "read")
        ]
    );
    assert_eq!(events[0].call, events[1].call);
    assert!(events
        .iter()
        .all(|e| e.provider_session.as_deref() == Some("s")));
    assert_ne!(events[0].key, events[1].key);
    assert_eq!(events[0].key, "1:sone");
    assert_eq!(events[1].key, "1:sone:4:beta");
}

#[test]
fn orca_only_links_unambiguous_native_sessions() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(
        "CREATE TABLE journal_items(session_id, kind, payload_json, output_blob);
         CREATE TABLE agent_session_records(session_id, record_json);",
    )
    .unwrap();
    let handle = json!({"handle":{"agent":"opencode2","nativeId":"engine"}});
    for (session, chain) in [
        ("reconnect", json!([handle, handle])),
        (
            "different",
            json!([handle,{"handle":{"agent":"opencode2","nativeId":"other"}}]),
        ),
        (
            "switch",
            json!([handle,{"handle":{"agent":"codex","nativeId":"engine"}}]),
        ),
        ("incomplete", json!([handle, {}])),
        ("empty", json!([])),
    ] {
        let record = json!({"provider":"opencode2","providerHandleChain":chain});
        db.execute(
            "INSERT INTO agent_session_records VALUES (?1,?2)",
            rusqlite::params![session, record.to_string()],
        )
        .unwrap();
        let payload = json!({"observedAt":123,"body":{"name":"skill","callId":"same",
            "state":"completed","input":{"id":"sample"}}});
        db.execute(
            "INSERT INTO journal_items VALUES (?1,'tool-call',?2,NULL)",
            rusqlite::params![session, payload.to_string()],
        )
        .unwrap();
    }
    let events = read(&db, Source::Orca, 0, 5).unwrap();
    assert_eq!(events.len(), 5);
    assert_eq!(events[0].provider_session.as_deref(), Some("engine"));
    assert!(events[1..].iter().all(|e| e.provider_session.is_none()));
    assert_ne!(events[0].key, events[1].key);
}

#[test]
fn orca_skill_envelope_uses_only_the_matching_footer() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(
        "CREATE TABLE journal_items(session_id, kind, payload_json, output_blob);
         CREATE TABLE agent_session_records(session_id, record_json);
         INSERT INTO agent_session_records VALUES
           ('s','{\"provider\":\"opencode2\",\"launchDirectory\":\"/home/test/.orca/bots/bot-2\"}');",
    ).unwrap();
    let envelope = concat!(
        "<skill_content name=\"sample\">\n",
        "Base directory for this skill: /home/test/.config/opencode/skills/sample\n",
        "body\n",
        "Base directory for this skill: /home/test/.orca/bots/bot-2/skills/sample\n",
        "Relative paths are relative to this base directory.\n\n",
        "<skill_files>\n<file>notes.md</file>\n</skill_files>\n</skill_content>"
    );
    for (call, output) in [
        ("valid", envelope.to_owned()),
        ("truncated", envelope.replace("</skill_content>", "")),
        (
            "wrong-skill",
            envelope.replace("name=\"sample\"", "name=\"other\""),
        ),
        ("wrong-bot", envelope.replace("bot-2", "bot-3")),
        (
            "body-only",
            envelope.replace(
                "Base directory for this skill: /home/test/.orca/bots/bot-2/skills/sample",
                "more body",
            ),
        ),
    ] {
        let payload = json!({"observedAt":123,"body":{"name":"skill","callId":call,
            "state":"completed","input":{"id":"sample"},"output":{"head":output}}});
        db.execute(
            "INSERT INTO journal_items VALUES ('s','tool-call',?1,NULL)",
            [payload.to_string()],
        )
        .unwrap();
    }
    let events = read(&db, Source::Orca, 0, 5).unwrap();
    assert_eq!(
        events
            .iter()
            .map(|e| (e.call.as_str(), e.origin))
            .collect::<Vec<_>>(),
        [
            ("valid", "native"),
            ("truncated", "unknown"),
            ("body-only", "unknown")
        ]
    );
}

#[test]
fn orca_distinguishes_shell_read_and_skill_identity() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(
        "CREATE TABLE journal_items(session_id, kind, payload_json, output_blob);
         CREATE TABLE agent_session_records(session_id, record_json);
         INSERT INTO agent_session_records VALUES ('s','{\"provider\":\"codex\",\"launchDirectory\":\"/work\"}');",
    ).unwrap();
    for body in [
        json!({"name":"read","callId":"one","state":"completed","input":{"path":"/.orca/bots/other/skills/sample/SKILL.md"}}),
        json!({"name":"shell","callId":"two","state":"completed","exitCode":0,"input":{"command":"Get-Content skills/sample/SKILL.md"}}),
        json!({"name":"shell","callId":"three","state":"completed","exitCode":1,"input":{"command":"Get-Content skills/sample/SKILL.md"}}),
        json!({"name":"skill","callId":"four","state":"completed","input":{"id":"sample"},"output":{"head":"Native entry: other 1.2.3 sha256=abc"}}),
        json!({"name":"skill","callId":"five","state":"completed","input":{"id":"sample"},"output":{"head":"Base directory for this skill: /work/skills/other"}}),
        json!({"name":"skill","callId":"six","state":"completed","input":{"id":"sample"},"test":true}),
        json!({"name":"skill","callId":"six","state":"completed","input":{"id":"sample"}}),
    ] {
        db.execute(
            "INSERT INTO journal_items VALUES ('s','tool-call',?1,NULL)",
            [json!({"observedAt":123,"body":body}).to_string()],
        )
        .unwrap();
    }
    let events = read(&db, Source::Orca, 0, 7).unwrap();
    assert_eq!(events.len(), 3);
    assert_eq!(events[0].directory.as_deref(), Some("/work"));
    assert_eq!(events[0].kind, "read");
    assert_eq!(events[1].kind, "read");
    assert_eq!(events[2].kind, "test");
}

#[test]
fn opencode_requires_successful_bash_exit_and_matching_skill_identity() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(
        "CREATE TABLE part(session_id, time_created, time_updated, data);
        CREATE TABLE session(id, directory); INSERT INTO session VALUES ('s','/work');",
    )
    .unwrap();
    for (call, tool, metadata) in [
        ("a", "bash", json!({"exit":0})),
        ("b", "bash", json!({"exit":1})),
        ("c", "bash", json!({})),
        (
            "d",
            "skill",
            json!({"name":"other","dir":"/work/skills/sample"}),
        ),
        (
            "e",
            "skill",
            json!({"name":"sample","dir":"/work/skills/other"}),
        ),
        (
            "f",
            "skill",
            json!({"name":"sample","dir":"/work/skills/sample"}),
        ),
    ] {
        let data = json!({"type":"tool","tool":tool,"callID":call,
            "state":{"status":"completed","input":{"name":"sample","command":"cat skills/sample/SKILL.md"},
            "metadata":metadata}});
        db.execute("INSERT INTO part VALUES ('s',10,20,?1)", [data.to_string()])
            .unwrap();
    }
    let events = read(&db, Source::OpenCode, 0, 6).unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].kind, "read");
    assert_eq!(events[1].kind, "loaded");
}
