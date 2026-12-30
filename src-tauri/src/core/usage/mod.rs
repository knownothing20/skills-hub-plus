//! Local usage index. History collection is independent of sync/watchers.
mod history;
mod mirrors;
pub(crate) use history::resume;
mod profiles;
mod sources;
#[cfg(test)]
mod tests;
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    io::Read,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Copy)]
enum Source {
    Orca,
    OpenCode,
    Codex,
}
impl Source {
    fn spec(self) -> (&'static str, &'static str, i64) {
        match self {
            Self::Orca => ("Orca", "journal_items", 4096),
            Self::OpenCode => ("OpenCode", "part", 2048),
            Self::Codex => ("Codex", "thread_items", 2048),
        }
    }
}

struct Record {
    key: String,
    call: String,
    provider_session: Option<String>,
    name: String,
    at: i64,
    engine: Option<String>,
    directory: Option<String>,
    kind: &'static str,
    version: Option<String>,
    origin: &'static str,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct UsageSnapshot {
    generated_at: i64,
    sources: Vec<UsageSource>,
    events: Vec<UsageEvent>,
    hints: Vec<UsageHint>,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct UsageSource {
    app: String,
    mirrored: usize,
    state: &'static str,
    oldest_at: Option<i64>,
    has_more: bool,
    scan_from: Option<i64>,
    history: &'static str,
}
#[derive(Serialize)]
struct UsageHint {
    app: String,
    account: String,
    name: String,
    reads: u32,
}
#[derive(Serialize)]
struct UsageEvent {
    app: String,
    engine: Option<String>,
    name: String,
    bot: Option<String>,
    account: Option<String>,
    at: i64,
    kind: String,
    version: Option<String>,
    origin: String,
}

// Check the window and single-segment content size before decoder allocation,
// then cap actual expansion. Unknown Orca wire formats give unknown metadata.
fn decode_blob(bytes: &[u8]) -> Option<String> {
    const MAX: u64 = 2 * 1024 * 1024;
    let frame = bytes.strip_prefix(&[1])?;
    let header = *frame.get(4)?;
    if !frame.starts_with(&[0x28, 0xb5, 0x2f, 0xfd]) || !matches!(header & 0x1f, 0 | 4) {
        return None;
    }
    let single = header & 32 != 0;
    if !single && *frame.get(5)? > 88 {
        return None;
    }
    let len = [usize::from(single), 2, 4, 8][(header >> 6) as usize];
    let offset = if single { 5 } else { 6 };
    let mut size = [0_u8; 8];
    size[..len].copy_from_slice(frame.get(offset..offset + len)?);
    if u64::from_le_bytes(size) > MAX {
        return None;
    }
    let decoder = ruzstd::decoding::StreamingDecoder::new(frame).ok()?;
    let mut text = String::new();
    decoder.take(MAX + 1).read_to_string(&mut text).ok()?;
    (text.len() as u64 <= MAX).then_some(text)
}

fn bot_folder(directory: Option<&str>) -> Option<String> {
    let path = directory?.replace('\\', "/");
    let parts: Vec<_> = path.split('/').collect();
    if parts.contains(&"..") {
        return None;
    }
    let triple = parts
        .windows(3)
        .find(|p| p[0].eq_ignore_ascii_case(".orca") && p[1].eq_ignore_ascii_case("bots"))?;
    let folder = triple[2];
    (folder.len() <= 96
        && !folder.is_empty()
        && folder
            .chars()
            .all(|c| c.is_alphanumeric() || c == '-' || c == '_'))
    .then(|| folder.to_owned())
}

fn initialize(cache: &Connection) -> Result<()> {
    cache.execute_batch(
        "
        PRAGMA temp_store=MEMORY;
        PRAGMA trusted_schema=OFF;
        PRAGMA cache_size=-1024;
        CREATE TABLE IF NOT EXISTS progress(app TEXT PRIMARY KEY, low INTEGER, high INTEGER, source BLOB);
        CREATE TABLE IF NOT EXISTS history_v2(app TEXT PRIMARY KEY, scan_from INTEGER, through_time INTEGER, capped INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS events(
            app TEXT, digest BLOB, name TEXT, at INTEGER, kind TEXT, engine TEXT,
            bot TEXT, version TEXT, origin TEXT, call_digest BLOB, PRIMARY KEY(app,digest)
        ) WITHOUT ROWID;
        CREATE INDEX IF NOT EXISTS recent_events ON events(app,at DESC);
        CREATE INDEX IF NOT EXISTS by_call ON events(app,call_digest);
    ",
    )?;
    Ok(())
}

// Keep an independent file and close the handle after each request. An older
// client can ignore it. Never initialize an unrelated DB as an index.
fn open_cache(path: &Path) -> Result<Connection> {
    const ID: i64 = 0x53485531;
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
        | OpenFlags::SQLITE_OPEN_CREATE
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let db = Connection::open_with_flags(path, flags)?;
    db.busy_timeout(Duration::from_millis(100))?;
    db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA temp_store=MEMORY;")?;
    let id: i64 = db.query_row("PRAGMA application_id", [], |r| r.get(0))?;
    if id == 0 {
        let empty: bool =
            db.query_row("SELECT NOT EXISTS(SELECT 1 FROM sqlite_schema)", [], |r| {
                r.get(0)
            })?;
        ensure!(empty, "foreign database");
        db.pragma_update(None, "application_id", ID)?;
    } else {
        ensure!(id == ID, "foreign database");
    }
    initialize(&db)?;
    Ok(db)
}

fn open_history(path: &Path) -> Result<Connection> {
    ensure!(path.is_file(), "source missing");
    let db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    db.busy_timeout(Duration::from_millis(40))?;
    db.execute_batch("PRAGMA query_only=ON; PRAGMA trusted_schema=OFF; PRAGMA temp_store=MEMORY; PRAGMA cache_size=-1024;")?;
    Ok(db)
}

const EVENT_LIMIT: i64 = 12000;

fn update(
    cache: &mut Connection,
    db: &Connection,
    source: Source,
    mode: history::Mode,
    now: i64,
) -> Result<history::Coverage> {
    let (app, table, batch) = source.spec();
    // Table names are static. Separate queries use the implicit rowid index.
    let boundary = |op: &str| -> rusqlite::Result<i64> {
        db.query_row(
            &format!("SELECT coalesce({op}(rowid),0) FROM {table}"),
            [],
            |r| r.get(0),
        )
    };
    let floor = boundary("min")?.saturating_sub(1).max(0);
    let max = boundary("max")?.max(0);
    let prev: Option<(i64, i64)> = cache
        .query_row(
            "SELECT low,high FROM progress WHERE app=?1 AND high IS NOT NULL",
            [app],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let prior = history::Coverage::load(cache, app)?;
    // Recheck v1 cursors with the new parsers, but retain the old snapshot
    // until a successful source read.
    let reset = prev.is_some_and(|(_, hi)| hi > max || hi < floor);
    let (low, high) = prev
        .filter(|_| !reset && prior.is_some())
        .unwrap_or((max, max));
    let gap = max - high > batch;
    let first = prev.is_none() || reset || prior.is_none();
    let auto = mode == history::Mode::Auto;
    let mut coverage = prior.filter(|_| !reset && !gap).unwrap_or_default();
    let mut next_low = if gap { max - batch } else { low.max(floor) };
    let fill = first || mode == history::Mode::Manual || (auto && coverage.needs_work(now));
    if !gap && fill && !coverage.capped {
        next_low = (next_low - batch).max(floor);
    }
    if auto && !first && prev == Some((next_low, max)) {
        coverage.more = next_low > floor;
        return Ok(coverage);
    }
    // Foreground reads recheck recent calls that completed in place. Avoid
    // fetching the same tail for every historical batch.
    let records = if first || gap {
        sources::read(db, source, next_low, max)?
    } else {
        let after = if auto {
            high
        } else {
            high.saturating_sub(96).max(floor)
        };
        let mut records = if after < max {
            sources::read(db, source, after, max)?
        } else {
            Vec::new()
        };
        if next_low < low.min(after) {
            records.extend(sources::read(db, source, next_low, low.min(after))?);
        }
        records
    };
    if first || gap || next_low != low {
        coverage.observe(
            db,
            source,
            next_low,
            if gap { max } else { low.min(max) },
            now,
        )?;
    }
    coverage.more = next_low > floor;
    let tx = cache.transaction()?;
    if reset || (first && max == 0) {
        tx.execute("DELETE FROM events WHERE app=?1", [app])?;
    }
    let mut changed = false;
    {
        let mut save = tx.prepare(
            "INSERT INTO events(app,digest,name,at,kind,engine,bot,version,origin,call_digest)
            VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)
            ON CONFLICT(app,digest) DO UPDATE SET name=excluded.name, at=excluded.at,
                kind=CASE WHEN events.kind='test' THEN 'test' ELSE excluded.kind END,
                engine=excluded.engine, bot=excluded.bot,
                version=excluded.version, origin=excluded.origin, call_digest=excluded.call_digest
            WHERE excluded.at >= events.at AND
                (name,at,kind,engine,bot,version,origin,call_digest) IS NOT
                (excluded.name,excluded.at,CASE WHEN events.kind='test' THEN 'test' ELSE excluded.kind END,
                 excluded.engine,excluded.bot,excluded.version,excluded.origin,excluded.call_digest)",
        )?;
        for rec in records {
            if rec.at > now || rec.at < 946684800000 {
                continue;
            }
            let key = Sha256::digest(rec.key.as_bytes());
            // Backfill can encounter an earlier, explicitly marked copy
            // after a later unmarked completion. Preserve the later metadata.
            if rec.kind == "test" {
                tx.execute(
                    "UPDATE events SET kind='test' WHERE app=?1 AND digest=?2 AND at>?3 AND kind!='test'",
                    params![app, &key[..], rec.at],
                )?;
            }
            let identity = mirrors::identity(&rec);
            changed |= save.execute(params![
                app,
                &key[..],
                rec.name,
                rec.at,
                rec.kind,
                rec.engine,
                bot_folder(rec.directory.as_deref()),
                rec.version,
                rec.origin,
                identity
            ])? != 0;
        }
    }
    if prev != Some((next_low, max)) {
        tx.execute(
            "UPDATE progress SET low=?2,high=?3 WHERE app=?1",
            params![app, next_low, max],
        )?;
    }
    if changed {
        let trimmed = tx.execute(
            "DELETE FROM events WHERE app=?1 AND digest IN
        (SELECT digest FROM events WHERE app=?1 ORDER BY at DESC LIMIT -1 OFFSET ?2)",
            params![app, EVENT_LIMIT],
        )?;
        coverage.capped |= trimmed > 0;
    }
    coverage.save(&tx, app)?;
    tx.commit()?;
    Ok(coverage)
}

fn gather(
    cache: &mut Connection,
    paths: &[(Source, PathBuf)],
    older: bool,
    now: i64,
) -> Result<UsageSnapshot> {
    let mut result = UsageSnapshot {
        generated_at: now,
        sources: vec![],
        events: vec![],
        hints: vec![],
    };
    let mut mirrors = mirrors::Mirrors::default();
    // Keep the matching index proportional to host observations, not to
    // every standalone editor read. Build it before visiting any provider.
    for (source, path) in paths
        .iter()
        .filter(|(s, _)| matches!(s, Source::Orca))
        .chain(paths.iter().filter(|(s, _)| !matches!(s, Source::Orca)))
    {
        let (app, _, _) = source.spec();
        history::select_source(cache, app, path)?;
        let mode = if older {
            history::Mode::Manual
        } else {
            history::Mode::Recent
        };
        let (state, coverage) = match open_history(path) {
            Ok(db) => match update(cache, &db, *source, mode, now) {
                Ok(c) => (if c.more || c.capped { "partial" } else { "ok" }, Some(c)),
                Err(_) => ("unsupported", None),
            },
            Err(_) => ("unavailable", None),
        };
        let mut stmt = cache.prepare(
            "SELECT name,at,kind,engine,bot,version,origin,call_digest FROM events e
            WHERE e.app=?1
            ORDER BY at DESC",
        )?;
        let mut rows = stmt.query([app])?;
        while let Some(r) = rows.next()? {
            let event = UsageEvent {
                app: app.to_owned(),
                name: r.get(0)?,
                at: r.get(1)?,
                kind: r.get(2)?,
                engine: r.get(3)?,
                bot: r.get(4)?,
                account: None,
                version: r.get(5)?,
                origin: r.get(6)?,
            };
            if let Ok(key) = r.get_ref(7)?.as_blob() {
                mirrors.observe(key, result.events.len(), &event);
            }
            result.events.push(event);
        }
        result.sources.push(UsageSource {
            app: app.to_owned(),
            mirrored: 0,
            state,
            oldest_at: None,
            has_more: coverage.is_some_and(|c| c.more && !c.capped),
            scan_from: coverage.and_then(|c| c.from),
            history: coverage.map_or("paused", |c| c.label(now)),
        });
    }
    mirrors.combine(&mut result);
    Ok(result)
}

fn locations(home: &Path, roaming: &Path) -> [(Source, PathBuf); 3] {
    let codex = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join(".codex"));
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join(".local/share"));
    [
        (Source::Orca, roaming.join("orca/agent-session-domain.db")),
        (Source::OpenCode, data.join("opencode/opencode.db")),
        (Source::Codex, codex.join("thread_history_1.sqlite")),
    ]
}

static READING: Mutex<()> = Mutex::new(());
pub(crate) fn snapshot(path: &Path, older: bool) -> Result<UsageSnapshot> {
    let home = dirs::home_dir().context("home")?;
    let roaming = dirs::config_dir().context("config")?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as i64;
    let _guard = READING.lock().map_err(|_| anyhow::anyhow!("busy"))?;
    let mut cache = open_cache(path)?;
    let mut result = gather(&mut cache, &locations(&home, &roaming), older, now)?;
    if let Some(root) = dirs::data_local_dir() {
        if let Ok((sources, hints, events)) = profiles::collect(&root, &mut cache) {
            result.sources.extend(sources);
            result.hints = hints;
            result.events.extend(events);
        } else {
            result.sources.push(UsageSource {
                app: "Doubao".into(),
                mirrored: 0,
                state: "unavailable",
                oldest_at: None,
                has_more: false,
                scan_from: None,
                history: "paused",
            });
        }
    }
    if result.sources.iter().any(|s| s.history == "filling") {
        resume(path.to_owned());
    }
    Ok(result)
}
