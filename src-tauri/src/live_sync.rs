//! Bounded event queue, debounced peer reconciliation and metadata-only audit.
//! The filesystem is authoritative. Notifications are hints, never copy orders.
use crate::core::{
    content_hash, index_file, installer, library_health, onboarding,
    peer_sync::{self, ReconcileOutcome},
    skill_store::{SkillRecord, SkillStore},
    stale_copies,
};
use notify::{Event, EventKind, RecursiveMode, Watcher};
use std::{
    collections::{BTreeMap, BTreeSet},
    hash::{Hash, Hasher},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::{Duration, Instant},
};
use tauri::{Emitter, Manager};

const QUIET: Duration = Duration::from_millis(850);
const CONFIRM: Duration = Duration::from_secs(2);
const AUDIT: Duration = Duration::from_secs(300);

fn key(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    if cfg!(windows) {
        raw.trim_start_matches("//?/").to_lowercase()
    } else {
        raw
    }
}

#[derive(Default)]
struct Index {
    paths: BTreeMap<String, (PathBuf, String)>,
    roots: BTreeSet<PathBuf>,
    discovery: BTreeSet<String>,
}

impl Index {
    fn load(
        store: &SkillStore,
        skills: &[SkillRecord],
        sources: &[(String, PathBuf)],
    ) -> anyhow::Result<Self> {
        let mut index = Self::default();
        for (_, root) in sources {
            index.roots.insert(root.clone());
            index.discovery.insert(key(root));
        }
        let targets = library_health::grouped_targets(store)?;
        // Whole-directory replacement invalidates a watcher attached to the old child.
        for t in targets
            .values()
            .flatten()
            .filter(|t| t.tool == crate::core::bot_sync::TOOL)
        {
            if crate::core::bot_sync::verify_target(store, t).is_ok() {
                if let Some(root) = Path::new(&t.target_path).parent() {
                    index.roots.insert(root.to_owned());
                }
            }
        }
        for skill in skills {
            let paths = targets
                .get(&skill.id)
                .into_iter()
                .flatten()
                .map(|t| PathBuf::from(&t.target_path))
                .chain(std::iter::once(PathBuf::from(&skill.central_path)));
            for path in paths.filter(|p| p.is_absolute()) {
                // Watch skill roots, never entire drives or unrelated project parents.
                if let Some(parent) = path.parent() {
                    if index.discovery.contains(&key(parent))
                        || path == Path::new(&skill.central_path)
                    {
                        if parent.parent().is_some() && parent.is_dir() {
                            index.roots.insert(parent.to_owned());
                        }
                    } else if path.is_dir() && !index.roots.contains(parent) {
                        index.roots.insert(path.clone());
                    }
                }
                index.paths.insert(key(&path), (path, skill.id.clone()));
            }
        }
        Ok(index)
    }

    fn classify(&self, path: &Path, dirty: &mut BTreeSet<String>) -> bool {
        for ancestor in path.ancestors() {
            let k = key(ancestor);
            if let Some((root, id)) = self.paths.get(&k) {
                let rel = path
                    .strip_prefix(ancestor)
                    .unwrap_or(path)
                    .to_string_lossy()
                    .replace('\\', "/");
                let name = rel.rsplit('/').next().unwrap_or_default();
                if rel.is_empty()
                    || rel == ".skillignore"
                    || (!peer_sync::is_ignored_rel(&rel)
                        && !content_hash::is_rel_ignored(
                            &rel,
                            name,
                            &content_hash::load_ignore_patterns(root),
                        ))
                {
                    dirty.insert(id.clone());
                }
                return false;
            }
            if self.discovery.contains(&k) {
                let rel = path.strip_prefix(ancestor).unwrap_or(path);
                let first = rel
                    .components()
                    .next()
                    .map(|c| c.as_os_str().to_string_lossy());
                return !first.is_some_and(|s| s.starts_with(['.', '_']))
                    && (rel.components().count() <= 1
                        || rel
                            .file_name()
                            .is_some_and(|n| n.eq_ignore_ascii_case("SKILL.md")));
            }
        }
        false
    }
}

// Audit stamps are invalidation hints only. Actual decisions always compare
// content and history, including edits that preserve size and modification time.
fn stamp(root: &Path) -> (u64, bool) {
    let mut complete = true;
    let rules = content_hash::load_ignore_patterns(root);
    let mut h = std::collections::hash_map::DefaultHasher::new();
    rules.hash(&mut h);
    for entry in walkdir::WalkDir::new(root)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|e| !content_hash::is_entry_ignored(root, e, &rules))
    {
        let Ok(entry) = entry else {
            complete = false;
            continue;
        };
        if entry.file_type().is_file() {
            entry.path().hash(&mut h);
            if let Ok(m) = entry.metadata() {
                m.len().hash(&mut h);
                m.modified().ok().hash(&mut h);
                let change = index_file::changed(entry.path(), &m);
                complete &= change.is_some();
                change.hash(&mut h);
            } else {
                complete = false;
            }
        }
    }
    (h.finish(), complete)
}

type Clean = BTreeMap<String, (u64, u64)>;
fn epoch() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[derive(Default)]
struct State {
    stamps: BTreeMap<String, (u64, bool)>,
    clean: Clean,
    conflicts: BTreeSet<String>,
    retry: BTreeSet<String>,
    failed: BTreeSet<String>,
    candidates: Vec<(String, PathBuf)>,
}
impl State {
    // Only skip startup work for a previously clean *whole* peer set.
    // No snapshot from disk is ever used to choose the winning copy.
    fn fingerprint(&self, index: &Index, id: &str) -> Option<u64> {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        let mut any = false;
        for (path, (_, owner)) in &index.paths {
            if owner != id {
                continue;
            }
            any = true;
            let &(digest, true) = self.stamps.get(path)? else {
                return None;
            };
            path.hash(&mut h);
            digest.hash(&mut h);
        }
        any.then(|| h.finish())
    }

    fn restore(&mut self, file: &Path, index: &Index, dirty: &mut BTreeSet<String>) {
        let now = epoch();
        let mut clean: Clean = index_file::load(file).unwrap_or_default();
        clean.retain(|id, (digest, at)| {
            now.checked_sub(*at).is_some_and(|age| age < 86400)
                && self.fingerprint(index, id) == Some(*digest)
        });
        dirty.retain(|id| !clean.contains_key(id));
        log::info!(
            "[live] startup verified={} recheck={}",
            clean.len(),
            dirty.len()
        );
        self.clean = clean;
    }

    fn audit(&mut self, index: &Index, dirty: &mut BTreeSet<String>) {
        self.stamps.retain(|path, _| index.paths.contains_key(path));
        for (path, (root, id)) in &index.paths {
            let value = stamp(root);
            if self.stamps.insert(path.clone(), value) != Some(value) {
                dirty.insert(id.clone());
            }
        }
        dirty.append(&mut self.failed);
    }
    fn discover<R: tauri::Runtime>(
        &mut self,
        app: &tauri::AppHandle<R>,
        store: &SkillStore,
        sources: &[(String, PathBuf)],
    ) -> anyhow::Result<()> {
        let plan = onboarding::local_candidates(store, sources)?;
        let mut candidates: Vec<_> = plan
            .groups
            .into_iter()
            .flat_map(|g| g.variants)
            .map(|v| (v.name, v.path))
            .collect();
        candidates.sort();
        if self.candidates != candidates {
            log::info!(
                "[live] discovery: {} roots, {} candidates",
                sources.len(),
                plan.total_skills_found
            );
            self.candidates = candidates;
            let _ = app.emit("local-candidates-changed", ());
        }
        Ok(())
    }

    fn sync<R: tauri::Runtime>(
        &mut self,
        app: &tauri::AppHandle<R>,
        store: &SkillStore,
        skills: &[SkillRecord],
        dirty: &BTreeSet<String>,
    ) -> BTreeSet<String> {
        let mut verified = BTreeSet::new();
        let before = self.conflicts.clone();
        self.conflicts
            .retain(|id| skills.iter().any(|s| &s.id == id));
        let mut adopted = 0;
        let mut checked = 0;
        for skill in skills.iter().filter(|s| dirty.contains(&s.id)) {
            checked += 1;
            let id = &skill.id;
            peer_sync::push_ignore_rules_to_targets(store, skill);
            match peer_sync::reconcile_skill(store, skill, true) {
                Ok(
                    ReconcileOutcome::Conflict { .. }
                    | ReconcileOutcome::Rollback { .. }
                    | ReconcileOutcome::TooManyFiles { .. },
                ) => {
                    self.failed.remove(id);
                    self.conflicts.insert(id.clone());
                    log::warn!("[live] {} requires review", skill.name);
                }
                Err(e) => {
                    // One prompt retry for a transient lock or save during copy.
                    // Retain the failure through stability confirmation so a
                    // persistent failure falls back to the periodic audit.
                    if self.failed.insert(id.clone()) {
                        self.retry.insert(id.clone());
                    }
                    self.conflicts.insert(id.clone());
                    log::warn!("[live] {} sync failed: {e:#}", skill.name);
                }
                Ok(outcome) => {
                    if peer_sync::is_pending(id)
                        || matches!(outcome, ReconcileOutcome::Initialized { .. })
                    {
                        self.retry.insert(id.clone());
                    } else {
                        self.failed.remove(id);
                        self.conflicts.remove(id);
                        if matches!(outcome, ReconcileOutcome::NoChange) {
                            verified.insert(id.clone());
                        }
                    }
                    if let ReconcileOutcome::Adopted { from, updated } = outcome {
                        adopted += 1;
                        log::info!(
                            "[live] {} adopted from {} -> {:?}",
                            skill.name,
                            from,
                            updated
                        );
                    }
                }
            }
        }
        if self.conflicts != before {
            crate::update_tray_alert(app, !self.conflicts.is_empty());
            if !self.conflicts.is_subset(&before) {
                crate::notify_sync_conflict(app, self.conflicts.len());
            }
        }
        if adopted > 0 || self.conflicts != before {
            let _ = app.emit("skills-updated", ());
        }
        if checked > 0 {
            log::info!(
                "[live] checked={checked} adopted={adopted} pending={} conflicts={}",
                self.retry.len(),
                self.conflicts.len()
            );
        }
        verified
    }
}

/// A directory copy can deliver SKILL.md before its scripts. Require two
/// matching observations separated by CONFIRM, even on a cold start.
#[derive(Default)]
struct CentralScan {
    pending: BTreeMap<PathBuf, (u64, Instant)>,
}

impl CentralScan {
    fn observe(
        &mut self,
        store: &SkillStore,
        root: &Path,
        now: Instant,
    ) -> anyhow::Result<Vec<String>> {
        let (names, _) = installer::discover_central(store, root)?;
        let mut waiting = BTreeMap::new();
        let mut added = Vec::new();
        for name in names {
            let path = root.join(&name);
            let (digest, complete) = stamp(&path);
            if !complete {
                continue;
            }
            let since = self
                .pending
                .get(&path)
                .filter(|(prev, _)| *prev == digest)
                .map_or(now, |(_, time)| *time);
            if now.duration_since(since) < CONFIRM {
                waiting.insert(path, (digest, since));
                continue;
            }
            match installer::register_central(store, root, &name, false) {
                Ok(_) => added.push(name),
                Err(e) => log::warn!("[live] central registration {name}: {e:#}"),
            }
        }
        self.pending = waiting;
        Ok(added)
    }
}

pub(crate) fn run<R: tauri::Runtime>(app: tauri::AppHandle<R>, store: SkillStore) {
    let (tx, rx) = mpsc::sync_channel::<Event>(512);
    let overflow = Arc::new(AtomicBool::new(false));
    let flag = overflow.clone();
    let send = tx.clone();
    let mut watcher =
        notify::recommended_watcher(move |event: notify::Result<Event>| match event {
            Ok(e) if matches!(e.kind, EventKind::Access(_)) => {}
            Ok(e) if !e.need_rescan() && !e.paths.is_empty() => {
                if send.try_send(e).is_err() {
                    flag.store(true, Ordering::Relaxed);
                }
            }
            _ => flag.store(true, Ordering::Relaxed),
        })
        .map_err(|err| log::warn!("Filesystem watcher unavailable: {err}"))
        .ok();
    // Keep the receiver connected even if the platform lacks a watcher.
    let _keepalive = tx;
    let cache = app
        .state::<Arc<crate::core::overview::OverviewCache>>()
        .inner()
        .clone();
    let mut watching = BTreeSet::new();
    let mut state = State::default();
    let mut index = Index::default();
    let mut dirty = BTreeSet::new();
    let mut events = BTreeSet::new();
    let mut next_audit = Instant::now();
    let mut next_registry_check = Instant::now();
    let mut membership = Vec::new();
    let mut central_scan = CentralScan::default();
    let mut confirm_at = None;
    let mut retry_at = None;
    let mut flush_at = None;
    let checkpoint = store.db_path().with_file_name("live-v1.cache");
    let mut initial = true;
    let mut sources = Vec::new();
    loop {
        let deadline = retry_at
            .into_iter()
            .chain(flush_at)
            .chain(confirm_at)
            .fold(next_audit.min(next_registry_check), Instant::min);
        if let Ok(event) = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            if events.len() < 1024 {
                events.extend(event.paths);
            } else {
                overflow.store(true, Ordering::Relaxed);
            }
            flush_at.get_or_insert_with(|| Instant::now() + QUIET);
            if Instant::now() < deadline.min(flush_at.unwrap()) {
                continue;
            }
        }
        let now = Instant::now();
        let lost = overflow.swap(false, Ordering::Relaxed);
        // Re-index newly assigned peers without waiting for the five-minute audit.
        // This also picks up assignments made by the standalone CLI.
        let mut changed = false;
        if now >= next_registry_check {
            next_registry_check = now + Duration::from_secs(5);
            if let Ok(keys) = store.membership() {
                changed = keys != membership;
                membership = keys;
            }
        }
        let mut audit = now >= next_audit || lost || changed;
        let mut discovery = audit || confirm_at.is_some_and(|at| now >= at);
        let flush = flush_at.is_some_and(|t| now >= t);
        if lost || flush {
            cache.invalidate(&events, lost);
        }
        if flush {
            flush_at = None;
            for path in std::mem::take(&mut events) {
                discovery |= index.classify(&path, &mut dirty);
            }
        }
        if retry_at.is_some_and(|t| now >= t) {
            dirty.append(&mut state.retry);
            retry_at = None;
        }
        if !audit && !discovery && dirty.is_empty() {
            continue;
        }
        let central = crate::core::central_repo::resolve_central_repo_path(&app, &store).ok();
        if discovery {
            confirm_at = None;
            if let Some(root) = central.as_deref() {
                match central_scan.observe(&store, root, now) {
                    Ok(added) => {
                        if !added.is_empty() {
                            log::info!("[live] registered {} new central skills", added.len());
                            audit = true;
                            changed = true;
                        }
                        if !central_scan.pending.is_empty() {
                            confirm_at = Some(Instant::now() + CONFIRM);
                        }
                    }
                    Err(err) => log::warn!("[live] central scan failed: {err:#}"),
                }
            }
        }
        if changed {
            let _ = app.emit("skills-updated", ());
            let _ = app.emit("overview-invalidated", ());
        }
        let skills = match store.list_skills() {
            Ok(v) => v,
            Err(e) => {
                log::warn!("Skill registry unavailable: {e}");
                next_audit = now + Duration::from_secs(15);
                continue;
            }
        };
        if audit || discovery {
            if let Ok(roots) = onboarding::live_roots(&store) {
                sources = roots;
            }
            if let Ok(next) = Index::load(&store, &skills, &sources) {
                index = next;
                if let Some(root) = central.filter(|p| installer::check_central(p).is_ok()) {
                    index.discovery.insert(key(&root));
                    index.roots.insert(root);
                }
            }
            if let Some(ref mut w) = watcher {
                for path in watching.difference(&index.roots) {
                    let _ = w.unwatch(path);
                }
                watching.retain(|p| index.roots.contains(p));
                for path in &index.roots {
                    if !watching.contains(path) && w.watch(path, RecursiveMode::Recursive).is_ok() {
                        watching.insert(path.clone());
                    }
                }
            }
            if let Err(e) = state.discover(&app, &store, &sources) {
                log::warn!("Discovery failed: {e}");
            }
        }
        if audit {
            state.audit(&index, &mut dirty);
            if initial && !lost {
                state.restore(&checkpoint, &index, &mut dirty);
            }
            if lost {
                dirty.extend(skills.iter().map(|s| s.id.clone()));
            }
            // The clean checkpoint predates any engine change. Recheck paused
            // copies against their saved fingerprint even if mtimes match.
            if let Ok(paused) = store.paused_bot_skills() {
                dirty.extend(paused);
            }
            next_audit = now
                + if watcher.is_some() && watching.len() == index.roots.len() {
                    AUDIT
                } else {
                    Duration::from_secs(60)
                };
            log::info!(
                "[live] audit watched={}/{} changed={} lost={lost}",
                watching.len(),
                index.roots.len(),
                dirty.len()
            );
        }
        if initial && !stale_copies::auto_refresh_stale_copies_enabled(&store) {
            dirty.clear();
        }
        initial = false;
        let refresh_bots = audit || discovery || !dirty.is_empty();
        if !dirty.is_empty() {
            let verified = state.sync(&app, &store, &skills, &dirty);
            let mut stable = BTreeMap::new();
            for id in verified {
                if let Some(digest) = state.fingerprint(&index, &id) {
                    stable.insert(id, digest);
                }
            }
            // Refresh the badges even for a same-mtime edit or a reverted conflict.
            // Never create a WebView just to display a notification.
            if !app.webview_windows().is_empty() {
                let _ = app.emit("overview-invalidated", ());
            }
            for (path, (root, id)) in &index.paths {
                if dirty.contains(id) {
                    state.stamps.insert(path.clone(), stamp(root));
                }
            }
            let before = state.clean.clone();
            state
                .clean
                .retain(|id, _| !dirty.contains(id) && skills.iter().any(|s| &s.id == id));
            for (id, digest) in stable {
                if state.fingerprint(&index, &id) == Some(digest) {
                    state.clean.insert(id, (digest, epoch()));
                }
            }
            if before != state.clean {
                index_file::save(&checkpoint, &state.clean);
            }
            dirty.clear();
            if !state.retry.is_empty() && retry_at.is_none() {
                retry_at = Some(Instant::now() + CONFIRM);
            }
        }
        // Reconcile membership after content sync so an edit never gets replaced on audit.
        if refresh_bots {
            if let Err(e) = crate::core::bot_sync::auto_sync(&store) {
                log::warn!("[bots] automatic sync: {e}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn central_copy_must_settle_and_never_assigns_targets() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let store = SkillStore::new(tmp.path().join("test.db"));
        store.ensure_schema()?;
        let root = tmp.path().join("skills");
        let path = root.join("new-skill");
        std::fs::create_dir_all(&path)?;
        let mut scan = CentralScan::default();
        let start = Instant::now();
        std::fs::write(path.join("SKILL.md"), "---\nname: partial")?;
        assert!(scan.observe(&store, &root, start)?.is_empty());
        std::fs::write(path.join("SKILL.md"), "---\nname: new-skill\n---\n")?;
        assert!(scan.observe(&store, &root, start + CONFIRM)?.is_empty());
        std::fs::write(path.join("script.py"), "test")?;
        assert!(scan.observe(&store, &root, start + CONFIRM * 2)?.is_empty());
        assert_eq!(
            scan.observe(&store, &root, start + CONFIRM * 3)?,
            ["new-skill"]
        );
        assert!(scan.observe(&store, &root, start + CONFIRM * 4)?.is_empty());
        let rows = store.list_skills()?;
        assert_eq!(rows.len(), 1);
        assert!(store.list_skill_targets(&rows[0].id)?.is_empty());
        Ok(())
    }

    #[test]
    fn no_change_is_idle_and_events_only_invalidate_one_skill() {
        let tmp = tempfile::tempdir().unwrap();
        let mut index = Index::default();
        index.discovery.insert(key(tmp.path()));
        for name in ["a", "b"] {
            let path = tmp.path().join(name);
            std::fs::create_dir(&path).unwrap();
            std::fs::write(path.join("SKILL.md"), "demo").unwrap();
            std::fs::write(path.join(".skillignore"), "local\n").unwrap();
            index.paths.insert(key(&path), (path, name.to_string()));
        }
        let mut dirty = BTreeSet::new();
        let mut state = State::default();
        state.audit(&index, &mut dirty);
        assert_eq!(dirty.len(), 2);
        let checkpoint = tmp.path().join("live-v1.cache");
        let clean: Clean = dirty
            .iter()
            .map(|id| {
                (
                    id.clone(),
                    (state.fingerprint(&index, id).unwrap(), epoch()),
                )
            })
            .collect();
        index_file::save(&checkpoint, &clean);
        state.restore(&checkpoint, &index, &mut dirty);
        assert!(dirty.is_empty());
        dirty.clear();
        state.audit(&index, &mut dirty);
        assert!(dirty.is_empty());
        assert!(index.classify(&tmp.path().join("new/SKILL.md"), &mut dirty));
        assert!(!index.classify(&tmp.path().join("a/local/private"), &mut dirty));
        assert!(dirty.is_empty());
        assert!(!index.classify(&tmp.path().join("a/SKILL.md"), &mut dirty));
        assert_eq!(dirty, BTreeSet::from(["a".to_string()]));
        dirty.clear();
        std::fs::write(tmp.path().join("b/new.md"), "new").unwrap();
        state.audit(&index, &mut dirty);
        assert_eq!(dirty, BTreeSet::from(["b".to_string()]));
        let mut restarted = State::default();
        restarted.audit(&index, &mut dirty);
        restarted.restore(&checkpoint, &index, &mut dirty);
        assert_eq!(dirty, BTreeSet::from(["b".to_string()]));
        std::fs::write(&checkpoint, "bad").unwrap();
        dirty.insert("a".to_string());
        restarted.restore(&checkpoint, &index, &mut dirty);
        assert_eq!(dirty.len(), 2);
    }
}
