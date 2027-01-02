//! Disposable, display-only index. Nothing in the write or conflict-resolution
//! paths can read this cache. Each GUI refresh uses one set of directory facts.
use super::{
    content_hash::{copy_digest, copy_entries},
    index_file,
    library_health::{self, LibraryHealthReport},
    mirror_check::{StaleMirror, MTIME_TOLERANCE_MS},
    peer_sync,
    skill_store::SkillStore,
    stale_copies::{self, StaleCopyStatus, StaleVerdict},
};
use anyhow::Result;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    io::Read,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant, SystemTime},
};

// Keep only digests, never file contents. A large tree still gets a correct
// result for this pass even when it exceeds the retention budget.
const MAX_FILES: usize = 16_384;
const RECHECK: Duration = Duration::from_secs(300);
const SLICE: u64 = 2 * 1024 * 1024;
#[derive(Default)]
struct Budget {
    bytes: u64,
    files: usize,
    until_pause: u64,
}
impl Budget {
    fn read(&mut self, path: &Path) -> Result<[u8; 32]> {
        let mut input = std::fs::File::open(path)?;
        let mut hash = Sha256::new();
        let mut buf = [0u8; 64 * 1024];
        self.files += 1;
        loop {
            let n = input.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hash.update(&buf[..n]);
            self.bytes += n as u64;
            self.until_pause += n as u64;
            if self.until_pause >= SLICE {
                self.until_pause = 0;
                std::thread::sleep(Duration::from_millis(3));
            }
        }
        Ok(hash.finalize().into())
    }
}

type FileMap = BTreeMap<String, FileStamp>;
#[derive(serde::Serialize, serde::Deserialize)]
struct FileStamp {
    changed: Option<i64>,
    len: u64,
    modified: SystemTime,
    hash: [u8; 32],
}
struct Root {
    files: BTreeMap<String, FileStamp>,
    all: [u8; 32],
    version: (String, u64),
    newest: u64,
    checked: Instant,
}

impl Root {
    fn scan(path: &Path, old: Option<&FileMap>, budget: &mut Budget) -> Result<Self> {
        let mut files = BTreeMap::new();
        let mut special = BTreeSet::new();
        for entry in copy_entries(path) {
            let entry = entry?;
            let rel = entry
                .path()
                .strip_prefix(path)?
                .to_string_lossy()
                .replace('\\', "/");
            if !entry.file_type().is_file() {
                special.insert(rel);
                continue;
            }
            let meta = entry.metadata()?;
            let len = meta.len();
            let modified = meta.modified()?;
            let changed = index_file::changed(entry.path(), &meta);
            let hash = match old.and_then(|r| r.get(&rel)) {
                Some(stamp)
                    if changed.is_some()
                        && stamp.changed == changed
                        && stamp.len == len
                        && stamp.modified == modified =>
                {
                    stamp.hash
                }
                _ => {
                    let digest = budget.read(entry.path())?;
                    let after = entry.path().metadata()?;
                    anyhow::ensure!(
                        after.len() == len
                            && after.modified()? == modified
                            && index_file::changed(entry.path(), &after) == changed,
                        "file changed during overview scan"
                    );
                    digest
                }
            };
            files.insert(
                rel,
                FileStamp {
                    changed,
                    len,
                    modified,
                    hash,
                },
            );
        }
        // Preserve the distinct membership rules of copy checks and peer labels.
        // A display digest never gets compared to a stored sync fingerprint.
        let all = copy_digest(
            &special,
            files.iter().map(|(name, file)| (name, &file.hash)),
        );
        let mut peer = Sha256::new();
        let mut newest = 0;
        let mut peer_time = 0;
        let mut found = false;
        for (name, file) in &files {
            let ms = file
                .modified
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64;
            newest = newest.max(ms);
            if !peer_sync::is_ignored_rel(name) {
                peer.update(name.as_bytes());
                peer.update([0]);
                peer.update(file.hash);
                peer_time = peer_time.max(ms);
                found = true;
            }
        }
        let version = if found {
            format!("{:x}", peer.finalize())
        } else {
            String::new()
        };
        Ok(Self {
            files,
            all,
            version: (version, peer_time),
            newest,
            checked: Instant::now(),
        })
    }
    fn subset_of(&self, source: &Self) -> bool {
        self.files.keys().all(|k| source.files.contains_key(k))
    }
}

pub(crate) struct Overview {
    pub health: LibraryHealthReport,
    pub copies: Vec<StaleCopyStatus>,
    pub mirrors: Vec<StaleMirror>,
    pub versions: HashMap<String, HashMap<String, String>>,
    pub files_read: usize,
    pub bytes_read: u64,
}

// The event thread must never wait behind hashing. A separate, bounded
// invalidation queue also catches same-size edits with a preserved timestamp.
#[derive(Default)]
struct Changes {
    paths: BTreeSet<PathBuf>,
    reset: bool,
}
#[derive(Default)]
pub struct OverviewCache {
    data: Mutex<Option<HashMap<PathBuf, Root>>>,
    changes: Mutex<Changes>,
}
impl OverviewCache {
    pub(crate) fn invalidate(&self, paths: &BTreeSet<PathBuf>, lost: bool) {
        if let Ok(mut changes) = self.changes.lock() {
            if lost || changes.paths.len() + paths.len() > 2048 {
                changes.reset = true;
                changes.paths.clear();
            } else if !changes.reset {
                changes.paths.extend(paths.iter().cloned());
            }
        }
    }

    pub(crate) fn report(
        &self,
        store: &SkillStore,
        central: &Path,
        force: bool,
        check: bool,
    ) -> Result<Overview> {
        let start = Instant::now();
        let mut data = self
            .data
            .lock()
            .map_err(|_| anyhow::anyhow!("overview lock"))?;
        let changes = std::mem::take(
            &mut *self
                .changes
                .lock()
                .map_err(|_| anyhow::anyhow!("change lock"))?,
        );
        let disk = store.db_path().with_file_name("overview-v1.cache");
        let reset = force || changes.reset;
        // Restore only per-file hints, never prior verdicts or directory facts.
        // The registry below is the sole source of paths to visit.
        let mut saved: HashMap<PathBuf, FileMap> = if data.is_none() && !reset {
            index_file::load(&disk).unwrap_or_default()
        } else {
            HashMap::new()
        };
        let roots = data.get_or_insert_with(HashMap::new);
        let mut changed = reset;
        if reset {
            roots.clear();
        }
        let mut touched = BTreeSet::new();
        for path in changes.paths {
            for parent in path.ancestors() {
                if saved.remove(parent).is_some() {
                    changed = true;
                }
                if let Some(root) = roots.get_mut(parent) {
                    changed = true;
                    touched.insert(parent.to_owned());
                    let relative = path
                        .strip_prefix(parent)?
                        .to_string_lossy()
                        .replace('\\', "/");
                    if relative.is_empty() {
                        roots.remove(parent);
                    } else {
                        root.files.retain(|name, _| {
                            name != &relative
                                && name
                                    .strip_prefix(relative.as_str())
                                    .is_none_or(|suffix| !suffix.starts_with('/'))
                        });
                    }
                    break;
                }
            }
        }
        let skills = store.list_skills()?;
        let by_skill = library_health::grouped_targets(store)?;
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)?
            .as_secs();
        let health = library_health::health_from_rows(store, central, &skills, &by_skill, now);
        let mut needed = BTreeSet::new();
        for skill in &skills {
            needed.insert(stale_copies::skill_source_dir(skill));
            needed.insert(PathBuf::from(&skill.central_path));
        }
        for target in by_skill.values().flatten() {
            needed.insert(PathBuf::from(&target.target_path));
        }
        let before = roots.len();
        roots.retain(|p, _| needed.contains(p));
        changed |= before != roots.len();
        let mut budget = Budget::default();
        let mut walked = 0;
        let mut errors = BTreeSet::new();
        for path in needed {
            if !path.is_dir() {
                changed |= roots.remove(&path).is_some();
                continue;
            }
            if !check
                && !touched.contains(&path)
                && roots
                    .get(&path)
                    .is_some_and(|r| r.checked.elapsed() < RECHECK)
            {
                continue;
            }
            walked += 1;
            let previous = saved.remove(&path);
            let old = roots.get(&path).map(|r| &r.files).or(previous.as_ref());
            match Root::scan(&path, old, &mut budget) {
                Ok(next) => {
                    changed |= old.is_none_or(|f| f.len() != next.files.len());
                    roots.insert(path, next);
                }
                Err(e) => {
                    log::warn!("[overview] incomplete read: {e}");
                    roots.remove(&path);
                    changed = true;
                    errors.insert(path);
                }
            }
        }

        let mut versions = HashMap::new();
        let mut copies = Vec::new();
        let mut mirrors = Vec::new();
        for skill in &skills {
            let targets = by_skill
                .get(&skill.id)
                .map(Vec::as_slice)
                .unwrap_or_default();
            let labels = peer_sync::labels_from_snapshots(skill, targets, |p| {
                roots.get(p).map(|r| r.version.clone()).unwrap_or_default()
            });
            if !labels.is_empty() {
                versions.insert(skill.id.clone(), labels);
            }
            let owner = stale_copies::skill_source_dir(skill);
            let central_path = Path::new(&skill.central_path);
            let source = roots.get(&owner);
            if let (Some(a), Some(b)) = (source, roots.get(central_path)) {
                if skill.source_type == "local"
                    && a.newest.abs_diff(b.newest) > MTIME_TOLERANCE_MS
                    && !a.version.0.is_empty()
                    && !b.version.0.is_empty()
                    && a.version.0 != b.version.0
                {
                    let verdict = if b.newest > a.newest || !b.subset_of(a) {
                        "hand_edited"
                    } else {
                        "behind"
                    };
                    mirrors.push(StaleMirror {
                        skill_id: skill.id.clone(),
                        name: skill.name.clone(),
                        owner_path: owner.to_string_lossy().into_owned(),
                        central_path: skill.central_path.clone(),
                        verdict: verdict.into(),
                    });
                }
            }
            for t in targets {
                let path = Path::new(&t.target_path);
                if t.mode != "copy" || t.status == "disabled" || owner == path {
                    continue;
                }
                let verdict = match (source, roots.get(path)) {
                    (Some(a), Some(b)) if a.all != b.all => {
                        stale_copies::difference_verdict(a.newest, b.newest, || {
                            Some(b.subset_of(a))
                        })
                    }
                    _ if errors.contains(&owner) || errors.contains(path) => StaleVerdict::Conflict,
                    _ => continue,
                };
                copies.push(StaleCopyStatus {
                    skill_id: skill.id.clone(),
                    skill_name: skill.name.clone(),
                    tool: t.tool.clone(),
                    target_path: t.target_path.clone(),
                    verdict,
                });
            }
        }
        let mut retained = 0;
        roots.retain(|_, r| {
            if retained + r.files.len() > MAX_FILES {
                return false;
            }
            retained += r.files.len();
            true
        });
        if changed || budget.files > 0 || !saved.is_empty() {
            let snapshot: BTreeMap<_, _> = roots.iter().map(|(path, r)| (path, &r.files)).collect();
            index_file::save(&disk, &snapshot);
        }
        log::info!(
            "[overview] dirs={walked} files={} bytes={} elapsed_ms={}",
            budget.files,
            budget.bytes,
            start.elapsed().as_millis()
        );
        Ok(Overview {
            health,
            copies,
            mirrors,
            versions,
            files_read: budget.files,
            bytes_read: budget.bytes,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::skill_store::{SkillRecord, SkillTargetRecord};
    use std::fs;

    #[test]
    fn overview_reads_unique_files_once_and_ignores_private_changes() {
        let tmp = tempfile::tempdir().unwrap();
        let store = SkillStore::new(tmp.path().join("test.db"));
        store.ensure_schema().unwrap();
        let central = tmp.path().join("central");
        let source = tmp.path().join("source");
        let copy = tmp.path().join("copy");
        for root in [&source, &central, &copy] {
            fs::create_dir_all(root.join("local")).unwrap();
            fs::write(root.join("SKILL.md"), "demo").unwrap();
            fs::write(root.join(".skillignore"), "local\n").unwrap();
            fs::write(root.join("local/state"), "private").unwrap();
        }
        store
            .upsert_skill(&SkillRecord {
                id: "s".into(),
                name: "demo".into(),
                description: None,
                source_type: "local".into(),
                source_ref: Some(source.to_string_lossy().into_owned()),
                source_subpath: None,
                source_revision: None,
                central_path: central.to_string_lossy().into_owned(),
                content_hash: None,
                created_at: 1,
                updated_at: 2,
                last_sync_at: None,
                last_seen_at: 1,
                enabled: true,
                status: "ok".into(),
            })
            .unwrap();
        for (tool, dir) in [("a", &source), ("b", &copy)] {
            store
                .upsert_skill_target(&SkillTargetRecord {
                    id: tool.into(),
                    skill_id: "s".into(),
                    tool: tool.into(),
                    scope: "global".into(),
                    project_path: None,
                    target_path: dir.to_string_lossy().into_owned(),
                    mode: "copy".into(),
                    status: "ok".into(),
                    last_error: None,
                    synced_at: Some(1),
                    instance: String::new(),
                })
                .unwrap();
        }
        // A file-only installation can omit nested empty folders. An ignored
        // child must not make its otherwise empty parent count as a change.
        fs::create_dir_all(source.join("examples/empty")).unwrap();
        fs::create_dir_all(copy.join("other/local")).unwrap();
        fs::write(copy.join("other/local/state"), "private").unwrap();
        let cache = OverviewCache::default();
        let first = cache.report(&store, tmp.path(), false, false).unwrap();
        assert_eq!((first.files_read, first.bytes_read), (3, 12));
        assert!(first.copies.is_empty() && first.versions.is_empty());
        let reopen = || {
            OverviewCache::default()
                .report(&store, tmp.path(), false, false)
                .unwrap()
        };
        let restored = reopen();
        assert_eq!((restored.files_read, restored.bytes_read), (0, 0));
        assert!(restored.copies.is_empty());
        assert!(stale_copies::scan_stale_copy_targets(&store)
            .unwrap()
            .is_empty());
        fs::write(tmp.path().join("overview-v1.cache"), "corrupt").unwrap();
        assert_eq!(reopen().files_read, 3);
        assert_eq!(reopen().files_read, 0);
        fs::write(copy.join("local/state"), "changed").unwrap();
        let warm = cache.report(&store, tmp.path(), false, true).unwrap();
        assert_eq!(warm.files_read, 0);
        let file = copy.join("SKILL.md");
        let original = file.metadata().unwrap().modified().unwrap();
        std::thread::sleep(Duration::from_millis(20));
        fs::write(&file, "edit").unwrap();
        fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(original)
            .unwrap();
        // Offline same-size edit with the old write time restored.
        assert_eq!(reopen().files_read, 1);
        cache.invalidate(&BTreeSet::from([file]), false);
        let changed = cache.report(&store, tmp.path(), false, false).unwrap();
        assert_eq!(changed.files_read, 1);
        assert_eq!(
            changed.copies,
            stale_copies::scan_stale_copy_targets(&store).unwrap()
        );
        assert_eq!(changed.copies.len(), 1);
        assert_eq!(changed.versions["s"].len(), 3);
        assert_eq!(
            cache
                .report(&store, tmp.path(), false, false)
                .unwrap()
                .files_read,
            0
        );
        cache.invalidate(&BTreeSet::new(), true);
        assert_eq!(
            cache
                .report(&store, tmp.path(), false, false)
                .unwrap()
                .files_read,
            3
        );
        assert_eq!(
            cache
                .report(&store, tmp.path(), true, false)
                .unwrap()
                .files_read,
            3
        );
        // Register a batch without changing any of the three existing roots.
        for n in 0..5 {
            let name = format!("extra-{n}");
            let path = tmp.path().join(&name);
            fs::create_dir(&path).unwrap();
            fs::write(path.join("SKILL.md"), "new").unwrap();
            let mut row = store.get_skill_by_id("s").unwrap().unwrap();
            row.id = name.clone();
            row.name = name;
            row.central_path = path.to_string_lossy().into_owned();
            row.source_ref = None;
            store.upsert_skill(&row).unwrap();
        }
        let batch = cache.report(&store, tmp.path(), false, false).unwrap();
        assert_eq!((batch.files_read, batch.bytes_read), (5, 15));
        assert_eq!(batch.health.summary.total, 6);
        assert_eq!(batch.copies, changed.copies);
    }
}
