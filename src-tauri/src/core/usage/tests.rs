use super::*;
use serde_json::json;

const NOW: i64 = 1_800_000_000_000;

#[test]
fn automatic_history_uses_journal_time_and_stops_before_ancient_rows() -> Result<()> {
    let mut cache = Connection::open_in_memory()?;
    initialize(&cache)?;
    let db = Connection::open_in_memory()?;
    db.execute_batch("CREATE TABLE thread_items(thread_id, item_id, created_at_ms, started_at_ms, completed_at_ms, item_type, item_json)")?;
    let day = 86_400_000;
    for (row, age) in [(1, 100), (3000, 36), (5100, 28), (7100, 45), (8000, 0)] {
        db.execute(
            "INSERT INTO thread_items(rowid,created_at_ms,item_type) VALUES (?1,?2,'not-a-skill')",
            params![row, NOW - age * day],
        )?;
    }
    history::select_source(&mut cache, "Codex", Path::new("history"))?;
    let pass = |cache: &mut Connection, mode| update(cache, &db, Source::Codex, mode, NOW);
    let first = pass(&mut cache, history::Mode::Recent)?;
    // One old timestamp in the newest batch must not stop backfill.
    assert_eq!(first.label(NOW), "filling");
    assert_eq!(pass(&mut cache, history::Mode::Auto)?.label(NOW), "filling");
    assert_eq!(pass(&mut cache, history::Mode::Auto)?.label(NOW), "covered");
    let low = |c: &Connection| {
        c.query_row("SELECT low FROM progress WHERE app='Codex'", [], |r| {
            r.get::<_, i64>(0)
        })
    };
    let before = low(&cache)?;
    assert!(before > 0);
    assert_eq!(pass(&mut cache, history::Mode::Auto)?.label(NOW), "covered");
    assert_eq!(low(&cache)?, before);
    assert_eq!(
        pass(&mut cache, history::Mode::Manual)?.label(NOW),
        "exhausted"
    );
    assert_eq!(low(&cache)?, 0);
    Ok(())
}

#[test]
fn legacy_progress_is_rescanned_once_without_changing_source() -> Result<()> {
    let mut cache = Connection::open_in_memory()?;
    initialize(&cache)?;
    let db = Connection::open_in_memory()?;
    db.execute_batch(r#"
        CREATE TABLE thread_items(thread_id, item_id, created_at_ms, started_at_ms, completed_at_ms, item_type, item_json);
        INSERT INTO thread_items(rowid,thread_id,item_id,created_at_ms,item_type,item_json) VALUES
          (1,'s','i',1799999999000,'commandExecution','{"status":"completed","exitCode":0,"command":"cat /example/skills/demo/SKILL.md"}'),
          (500,'s','j',1799999999500,'other','{}');
        PRAGMA query_only=ON;
    "#)?;
    cache.execute(
        "INSERT INTO progress(app,low,high) VALUES('Codex',0,500)",
        [],
    )?;
    for _ in 0..2 {
        let c = update(&mut cache, &db, Source::Codex, history::Mode::Auto, NOW)?;
        assert_eq!(c.label(NOW), "exhausted");
        assert_eq!(
            cache.query_row("SELECT count(*) FROM events", [], |r| r.get::<_, i64>(0))?,
            1
        );
    }
    Ok(())
}

#[test]
fn cache_survives_restart_and_separates_sources() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("usage-cache-v1.sqlite");
    let journal = dir.path().join("history.sqlite");
    let db = Connection::open(&journal)?;
    db.execute_batch(r#"
        CREATE TABLE thread_items(thread_id, item_id, created_at_ms, started_at_ms, completed_at_ms, item_type, item_json);
        INSERT INTO thread_items VALUES ('private-thread','private-item',1799999999900,NULL,NULL,'commandExecution',
          '{"status":"completed","exitCode":0,"command":"cat /private-dir/skills/demo/SKILL.md"}');
    "#)?;
    let paths = [(Source::Codex, journal.clone())];
    let mut cache = open_cache(&path)?;
    assert_eq!(gather(&mut cache, &paths, false, NOW)?.events.len(), 1);
    drop(cache);
    let mut reopened = open_cache(&path)?;
    let cursor: i64 =
        reopened.query_row("SELECT high FROM progress WHERE app='Codex'", [], |r| {
            r.get(0)
        })?;
    assert_eq!(cursor, 1);
    assert_eq!(gather(&mut reopened, &paths, false, NOW)?.events.len(), 1);
    let writes: i64 = reopened.query_row("SELECT total_changes()", [], |r| r.get(0))?;
    assert_eq!(writes, 0);
    assert!(open_cache(&journal).is_err());
    let changed = [(Source::Codex, dir.path().join("other.sqlite"))];
    assert!(gather(&mut reopened, &changed, false, NOW)?
        .events
        .is_empty());
    drop(reopened);
    let bytes = std::fs::read(path)?;
    assert!(!String::from_utf8_lossy(&bytes).contains("private-"));
    Ok(())
}

#[test]
fn host_and_engine_same_call_count_once_but_distinct_calls_survive() -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path().join("source.sqlite");
    let db = Connection::open(&path)?;
    db.execute_batch(r#"
        CREATE TABLE journal_items(session_id,kind,payload_json,output_blob);
        CREATE TABLE agent_session_records(session_id PRIMARY KEY,record_json);
        INSERT INTO agent_session_records VALUES('s','{"provider":"opencode2","launchDirectory":"/home/test/.orca/bots/agent-a"}');
        INSERT INTO journal_items VALUES('s','tool-call','{"observedAt":1799999999999,"body":{"callId":"call1","name":"skill","state":"completed","input":{"id":"draft"}}}',NULL);
        CREATE TABLE session(id PRIMARY KEY,directory);
        INSERT INTO session VALUES('engine','/home/test/.orca/bots/agent-a');
        CREATE TABLE part(session_id,time_created,time_updated,data);
        INSERT INTO part VALUES('engine',1799999999900,1799999999901,'{"type":"tool","tool":"skill","callID":"call1","state":{"status":"completed","input":{"name":"draft"}}}');
        INSERT INTO part VALUES('engine',1799999999950,1799999999951,'{"type":"tool","tool":"skill","callID":"call2","state":{"status":"completed","input":{"name":"draft"}}}');
    "#)?;
    let mut cache = Connection::open_in_memory()?;
    initialize(&cache)?;
    let paths = [(Source::Orca, path.clone()), (Source::OpenCode, path)];
    for _ in 0..2 {
        let snapshot = gather(&mut cache, &paths, false, NOW)?;
        assert_eq!(snapshot.events.len(), 2);
        assert_eq!(snapshot.events[0].app, "Orca");
        assert_eq!(snapshot.events[1].app, "OpenCode");
    }
    Ok(())
}

#[test]
fn indexed_tail_backfill_dedup_and_private_fields() -> Result<()> {
    let root = tempfile::tempdir()?;
    let missing = root.path().join("missing.sqlite");
    let path = root.path().join("demo.sqlite");
    let db = Connection::open(&path)?;
    db.execute_batch(r#"CREATE TABLE journal_items(session_id,kind,payload_json,output_blob);
        CREATE TABLE agent_session_records(session_id PRIMARY KEY,record_json);
        INSERT INTO agent_session_records VALUES('private-id','{"provider":"opencode2","launchDirectory":"/home/private-user/.orca/bots/bot-40"}');"#)?;
    let insert = |id: i64, call: &str, state: &str| -> Result<()> {
        let payload = json!({"observedAt":NOW-id,"body":{"name":"skill","callId":call,
            "input":{"id":"sample"},"state":state,"output":{"head":"private-body"}}});
        db.execute("INSERT OR REPLACE INTO journal_items(rowid,session_id,kind,payload_json) VALUES(?1,'private-id','tool-call',?2)",params![id,payload.to_string()])?;
        Ok(())
    };
    insert(1, "older", "completed")?;
    insert(4999, "same", "completed")?;
    insert(5000, "same", "completed")?;
    insert(5001, "late", "running")?;
    let mut cache = Connection::open_in_memory()?;
    initialize(&cache)?;
    let paths = [
        (Source::Orca, path.clone()),
        (Source::Codex, missing.clone()),
        (Source::OpenCode, path.clone()),
    ];
    let first = gather(&mut cache, &paths, false, NOW)?;
    assert_eq!(first.events.len(), 1);
    assert_eq!(first.events[0].bot.as_deref(), Some("bot-40"));
    assert!(first.sources[0].has_more);
    assert_eq!(first.sources[1].state, "unavailable");
    assert_eq!(first.sources[2].state, "unsupported");
    assert!(!missing.exists());
    let text = serde_json::to_string(&first)?;
    assert!(!text.contains("private-"));
    assert!(!text.contains("same"));
    assert!(open_history(&path)?
        .execute("DELETE FROM journal_items", [])
        .is_err());
    insert(5001, "late", "failed")?;
    let refreshed = gather(&mut cache, &paths, false, NOW)?;
    assert_eq!(refreshed.events.len(), 2);
    assert!(refreshed.events.iter().any(|e| e.kind == "failed"));
    let all = gather(&mut cache, &paths, true, NOW)?;
    assert_eq!(all.events.len(), 3);
    assert!(!all.sources[0].has_more);
    assert_eq!(gather(&mut cache, &paths, true, NOW)?.events.len(), 3);
    db.execute("DELETE FROM journal_items", [])?;
    assert!(gather(&mut cache, &paths, false, NOW)?.events.is_empty());
    Ok(())
}

#[test]
fn bounded_decoder_and_explicit_bot_roots() {
    assert!(decode_blob(&[1, 0x28, 0xb5, 0x2f, 0xfd, 0x00, 255]).is_none());
    assert!(decode_blob(&[
        1, 0x28, 0xb5, 0x2f, 0xfd, 0xe0, 255, 255, 255, 255, 255, 255, 255, 255
    ])
    .is_none());
    assert_eq!(
        bot_folder(Some(r"C:\test\.orca\bots\bot-a\notes")).as_deref(),
        Some("bot-a")
    );
    assert!(bot_folder(Some("/work/bots/other")).is_none());
    assert!(bot_folder(Some("/work/.orca/bots/../other")).is_none());
}
