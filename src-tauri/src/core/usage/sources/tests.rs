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
