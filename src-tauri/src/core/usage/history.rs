//! Persist a scan boundary independently of the oldest observed Skill. Most
//! journal entries are not skills. Never walk a whole source looking for one.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

const WINDOW: i64 = 30 * 86_400_000;
const EARLIEST: i64 = 946_684_800_000;
static ACTIVE: AtomicBool = AtomicBool::new(false);

#[derive(PartialEq, Eq, Copy, Clone)]
pub(super) enum Mode {
    Recent,
    Manual,
    Auto,
}

#[derive(Default, Clone, Copy)]
pub(super) struct Coverage {
    pub(super) from: Option<i64>,
    through: Option<i64>,
    pub(super) capped: bool,
    pub(super) more: bool,
}

// Only re-index journals whose parser changed. In particular, a large Codex
// journal keeps its existing cursors and gains session keys incrementally.
fn coverage_key(app: &str) -> &str {
    match app {
        "Orca" => "Orca:v3",
        "OpenCode" => "OpenCode:v3",
        _ => app,
    }
}

impl Coverage {
    pub(super) fn load(cache: &Connection, app: &str) -> Result<Option<Self>> {
        Ok(cache
            .query_row(
                "SELECT scan_from,through_time,capped FROM history_v2 WHERE app=?1",
                [coverage_key(app)],
                |r| {
                    Ok(Self {
                        from: r.get(0)?,
                        through: r.get(1)?,
                        capped: r.get(2)?,
                        more: true,
                    })
                },
            )
            .optional()?)
    }

    pub(super) fn save(&self, cache: &Connection, app: &str) -> Result<()> {
        cache.execute(
            "INSERT INTO history_v2(app,scan_from,through_time,capped) VALUES (?1,?2,?3,?4)
             ON CONFLICT(app) DO UPDATE SET scan_from=?2,through_time=?3,capped=?4
             WHERE (scan_from,through_time,capped) IS NOT (?2,?3,?4)",
            params![coverage_key(app), self.from, self.through, self.capped],
        )?;
        Ok(())
    }

    // Use the whole bounded interval, not one backdated item or one sparse
    // Skill event. Timestamp columns are not indexed on all supported clients.
    pub(super) fn observe(
        &mut self,
        db: &Connection,
        source: Source,
        lo: i64,
        hi: i64,
        now: i64,
    ) -> Result<()> {
        let (_, table, _) = source.spec();
        let field=match source {
            Source::Orca=>"CASE WHEN length(CAST(payload_json AS BLOB))<=4194304 AND json_valid(payload_json) THEN payload_json ->> '$.observedAt' END",
            Source::OpenCode=>"coalesce(time_updated,time_created)",
            Source::Codex=>"coalesce(completed_at_ms,started_at_ms,created_at_ms)",
        };
        let sql=format!("SELECT min(t),max(t) FROM (SELECT {field} AS t FROM {table} WHERE rowid>?1 AND rowid<=?2) WHERE t BETWEEN ?3 AND ?4");
        let (start, end): (Option<i64>, Option<i64>) =
            db.query_row(&sql, params![lo, hi, EARLIEST, now], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?;
        if let Some(t) = start {
            self.from = Some(self.from.map_or(t, |v| v.min(t)));
        }
        if end.is_some() {
            self.through = end;
        }
        Ok(())
    }

    pub(super) fn needs_work(self, now: i64) -> bool {
        !self.capped && self.through.is_none_or(|t| t > now - WINDOW)
    }
    pub(super) fn label(self, now: i64) -> &'static str {
        if self.capped {
            "capped"
        } else if !self.more {
            "exhausted"
        } else if self.needs_work(now) {
            "filling"
        } else {
            "covered"
        }
    }
}

// A different profile must never inherit another profile's cached evidence,
// even when its own history is unavailable.
pub(super) fn select_source(cache: &mut Connection, app: &str, path: &Path) -> Result<()> {
    let identity = Sha256::digest(path.as_os_str().as_encoded_bytes());
    let same: bool = cache.query_row(
        "SELECT EXISTS(SELECT 1 FROM progress WHERE app=?1 AND source=?2)",
        params![app, &identity[..]],
        |r| r.get(0),
    )?;
    if !same {
        let tx = cache.transaction()?;
        tx.execute("DELETE FROM events WHERE app=?1", [app])?;
        tx.execute(
            "DELETE FROM history_v2 WHERE app IN (?1,?2)",
            params![app, coverage_key(app)],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO progress(app,source) VALUES(?1,?2)",
            params![app, &identity[..]],
        )?;
        tx.commit()?;
    }
    Ok(())
}

// Finite worker, independent of sync. Release all handles between batches.
pub(crate) fn resume(path: PathBuf) {
    if ACTIVE.swap(true, Ordering::AcqRel) {
        return;
    }
    if std::thread::Builder::new()
        .name("usage-history".into())
        .spawn(move || {
            struct Finished;
            impl Drop for Finished {
                fn drop(&mut self) {
                    ACTIVE.store(false, Ordering::Release);
                }
            }
            let _finished = Finished;
            #[cfg(windows)]
            {
                use windows_sys::Win32::System::Threading::{
                    GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN,
                };
                // SAFETY: the pseudo-handle and background mode are scoped to this
                // dedicated worker. No other thread is reprioritized.
                unsafe {
                    SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN);
                }
            }
            let (Some(home), Some(roaming)) = (dirs::home_dir(), dirs::config_dir()) else {
                return;
            };
            let mut queue = std::collections::VecDeque::from(locations(&home, &roaming));
            std::thread::sleep(Duration::from_secs(12));
            while let Some((source, journal)) = queue.pop_front() {
                let started = Instant::now();
                match one_batch(&path, source, &journal) {
                    Ok(true) => queue.push_back((source, journal)),
                    Ok(false) => {}
                    Err(_) => log::debug!("Usage history unavailable: {}", source.spec().0),
                }
                if !queue.is_empty() {
                    std::thread::sleep(
                        (started.elapsed() * 10)
                            .clamp(Duration::from_millis(1100), Duration::from_secs(10)),
                    );
                }
            }
        })
        .is_err()
    {
        ACTIVE.store(false, Ordering::Release);
    }
}

fn one_batch(path: &Path, source: Source, journal: &Path) -> Result<bool> {
    let Ok(_guard) = READING.try_lock() else {
        return Ok(true);
    };
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as i64;
    let mut cache = open_cache(path)?;
    select_source(&mut cache, source.spec().0, journal)?;
    let db = open_history(journal)?;
    let coverage = update(&mut cache, &db, source, Mode::Auto, now)?;
    Ok(coverage.more && coverage.needs_work(now))
}
