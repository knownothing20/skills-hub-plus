//! Bounded event queue, debounced peer reconciliation and metadata-only audit.
//! The filesystem is authoritative. Notifications are hints, never copy orders.
use crate::core::{
    content_hash, onboarding,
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
        for skill in skills {
            let paths = store
                .list_skill_targets(&skill.id)?
                .into_iter()
                .map(|t| PathBuf::from(t.target_path))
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
                    } else if path.is_dir() {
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
fn stamp(root: &Path) -> u64 {
    let rules = content_hash::load_ignore_patterns(root);
    let mut h = std::collections::hash_map::DefaultHasher::new();
    rules.hash(&mut h);
    for entry in walkdir::WalkDir::new(root)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|e| !content_hash::is_entry_ignored(root, e, &rules))
        .flatten()
    {
        if entry.file_type().is_file() {
            entry.path().hash(&mut h);
            if let Ok(m) = entry.metadata() {
                m.len().hash(&mut h);
                m.modified().ok().hash(&mut h);
            }
        }
    }
    h.finish()
}

#[derive(Default)]
struct State {
    stamps: BTreeMap<String, u64>,
    conflicts: BTreeSet<String>,
    retry: BTreeSet<String>,
    failed: BTreeSet<String>,
    candidates: Vec<(String, PathBuf)>,
}
impl State {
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
    ) {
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
                    self.conflicts.insert(id.clone());
                    log::warn!("[live] {} requires review", skill.name);
                }
                Err(e) => {
                    self.failed.insert(id.clone());
                    self.conflicts.insert(id.clone());
                    log::warn!("[live] {} sync failed: {e:#}", skill.name);
                }
                Ok(outcome) => {
                    self.failed.remove(id);
                    if peer_sync::is_pending(id)
                        || matches!(outcome, ReconcileOutcome::Initialized { .. })
                    {
                        self.retry.insert(id.clone());
                    } else {
                        self.conflicts.remove(id);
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
    let mut retry_at = None;
    let mut flush_at = None;
    let mut initial = true;
    let mut sources = Vec::new();
    loop {
        let deadline = retry_at
            .into_iter()
            .chain(flush_at)
            .fold(next_audit, Instant::min);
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
        let audit = now >= next_audit || lost;
        let mut discovery = audit;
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
            if lost {
                dirty.extend(skills.iter().map(|s| s.id.clone()));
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
        if !dirty.is_empty() {
            state.sync(&app, &store, &skills, &dirty);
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
            dirty.clear();
            if !state.retry.is_empty() && retry_at.is_none() {
                retry_at = Some(Instant::now() + CONFIRM);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
    }
}
