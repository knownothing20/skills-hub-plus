//! Bounded event queue, debounced peer reconciliation and metadata-only audit.
//! The filesystem is authoritative. Notifications are hints, never copy orders.
use crate::core::{
    bot_sync::{self, AutoSyncReport},
    content_hash, index_file, installer, library_health, onboarding,
    peer_sync::{self, ReconcileOutcome},
    skill_store::{SkillRecord, SkillStore},
    stale_copies,
};
use notify::{event::ModifyKind, Event, EventKind, RecursiveMode, Watcher};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    hash::{Hash, Hasher},
    path::{Path, PathBuf},
    sync::{mpsc, Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};
use tauri::{Emitter, Manager};

const QUIET: Duration = Duration::from_millis(850);
const CONFIRM: Duration = Duration::from_secs(2);
const AUDIT: Duration = Duration::from_secs(300);
const WATCH_RETRY: Duration = Duration::from_secs(15);
/// 手动全量同步最多跟进几轮稳定复核再回报；之后仍在写入的留给后台继续处理。
const FULL_SYNC_ROUNDS: u8 = 4;
/// 等待后台线程回报的上限。超时不取消同步，只是先告诉调用方「仍在进行」。
const FULL_SYNC_TIMEOUT: Duration = Duration::from_secs(600);

/// 事件线程的唯一入口：文件变化提示和手动全量同步请求走同一个队列，
/// 由同一套稳定复核、失败重试、冲突提示和界面刷新逻辑处理。
pub(crate) enum Msg {
    Fs(Event),
    FullSync(mpsc::Sender<FullSyncReport>),
}

/// 一次手动全量同步的结果。每个技能只归入一类，优先级：失败 > 冲突 > 待复核 > 已采纳 > 无变化。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FullSyncReport {
    pub adopted: usize,
    pub unchanged: usize,
    /// 内容仍在变化，尚未通过两轮一致的稳定复核；后台会继续跟进。
    pub pending: usize,
    /// 多份副本各改各的、回滚到历史版本或文件过多，需要用户处理。
    pub conflicts: usize,
    /// 读写出错；后台巡检会继续重试。
    pub failed: usize,
    /// Bot counts are independent of skill counts and may overlap each other.
    pub offline_bots: usize,
    pub skipped_bots: usize,
    pub bot_check_failed: bool,
}

impl FullSyncReport {
    /// 托盘通知用的中文摘要（托盘菜单本身也是中文）。
    pub(crate) fn tray_summary(&self) -> String {
        let mut parts = vec![format!(
            "采纳 {} 个，无变化 {} 个",
            self.adopted, self.unchanged
        )];
        if self.pending > 0 {
            parts.push(format!("{} 个待复核", self.pending));
        }
        if self.conflicts > 0 {
            parts.push(format!("{} 个需要你处理", self.conflicts));
        }
        if self.failed > 0 {
            parts.push(format!("{} 个失败", self.failed));
        }
        if self.offline_bots > 0 {
            parts.push(format!("{} 个 Bot 离线或未发现", self.offline_bots));
        }
        if self.skipped_bots > 0 {
            parts.push(format!("跳过 {} 项 Bot 检查", self.skipped_bots));
        }
        if self.bot_check_failed {
            parts.push("Bot 检查未完成".to_owned());
        }
        let title = if parts.len() == 1 {
            "同步完成"
        } else {
            "同步结果"
        };
        format!("{title}：{}", parts.join("；"))
    }
}

/// 托管在 Tauri 状态里的请求入口。
pub(crate) struct LiveSync {
    tx: mpsc::SyncSender<Msg>,
    in_flight: Mutex<()>,
    deferred: Mutex<Vec<String>>,
}

#[tauri::command]
pub(crate) fn get_deferred_skill_ids(live: tauri::State<'_, LiveSync>) -> Vec<String> {
    live.deferred
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

fn publish_deferred<R: tauri::Runtime>(app: &tauri::AppHandle<R>, ids: &BTreeSet<String>) {
    let live = app.state::<LiveSync>();
    let mut current = live.deferred.lock().unwrap_or_else(|e| e.into_inner());
    if current.iter().ne(ids.iter()) {
        *current = ids.iter().cloned().collect();
        let payload = current.clone();
        drop(current);
        let _ = app.emit("deferred-skills-changed", payload);
    }
}

/// 建立事件队列并启动事件线程。必须在界面可能发起同步请求之前调用。
pub(crate) fn start<R: tauri::Runtime>(app: tauri::AppHandle<R>, store: SkillStore) {
    let (tx, rx) = mpsc::sync_channel::<Msg>(512);
    app.manage(LiveSync {
        tx: tx.clone(),
        in_flight: Mutex::new(()),
        deferred: Mutex::default(),
    });
    std::thread::spawn(move || run(app, store, tx, rx));
}

/// 请求事件线程做一次全量同步，并等它跟进完稳定复核后回报。
/// 阻塞调用：只能在 `spawn_blocking` 或独立线程里用。
pub(crate) fn request_full_sync<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
) -> anyhow::Result<FullSyncReport> {
    let live = app
        .try_state::<LiveSync>()
        .ok_or_else(|| anyhow::anyhow!("SYNC_UNAVAILABLE|live sync is not running"))?;
    request_report(&live)
}

fn request_report(live: &LiveSync) -> anyhow::Result<FullSyncReport> {
    let _request = live
        .in_flight
        .try_lock()
        .map_err(|_| anyhow::anyhow!("SYNC_BUSY|full sync already running"))?;
    let (reply, report) = mpsc::channel();
    live.tx
        .try_send(Msg::FullSync(reply))
        .map_err(|err| match err {
            mpsc::TrySendError::Full(_) => anyhow::anyhow!("SYNC_BUSY|sync queue is full"),
            mpsc::TrySendError::Disconnected(_) => {
                anyhow::anyhow!("SYNC_UNAVAILABLE|live sync stopped")
            }
        })?;
    report
        .recv_timeout(FULL_SYNC_TIMEOUT)
        .map_err(|err| match err {
            mpsc::RecvTimeoutError::Timeout => {
                anyhow::anyhow!("SYNC_TIMEOUT|sync is still running in the background")
            }
            mpsc::RecvTimeoutError::Disconnected => {
                anyhow::anyhow!("SYNC_UNAVAILABLE|live sync stopped")
            }
        })
}

/// 一个等待回报的全量同步请求。`ids` 在事件线程读到技能列表时才确定。
struct Waiter {
    reply: mpsc::Sender<FullSyncReport>,
    ids: Option<BTreeSet<String>>,
    adopted: BTreeSet<String>,
    rounds: u8,
    waiting: BTreeSet<String>,
}

fn summarize(ids: &BTreeSet<String>, adopted: &BTreeSet<String>, state: &State) -> FullSyncReport {
    let bots = &state.bots;
    let mut report = FullSyncReport {
        offline_bots: bots.offline,
        skipped_bots: bots.skipped,
        bot_check_failed: bots.check_failed,
        ..Default::default()
    };
    for id in ids {
        if state.failed.contains(id) || bots.failed.contains(id) {
            report.failed += 1;
        } else if state.conflicts.contains(id) || bots.conflicts.contains(id) {
            report.conflicts += 1;
        } else if state.retry.contains(id) || bots.pending.contains(id) {
            report.pending += 1;
        } else if bots.unavailable.contains(id) {
            // A source can be unavailable *because* the peer is waiting
            // for confirmation. Only stable, unavailable sources have failed.
            report.failed += 1;
        } else if adopted.contains(id) {
            report.adopted += 1;
        } else {
            report.unchanged += 1;
        }
    }
    report
}

/// 本轮同步之后，回报已经跟进完的请求；仍在复核的保留到下一轮。
fn settle_waiters(waiters: &mut Vec<Waiter>, state: &mut State, checked: &BTreeSet<String>) {
    waiters.retain_mut(|w| {
        let Some(ids) = &w.ids else {
            return true;
        };
        // Unrelated filesystem bursts are not confirmation rounds.
        if !ids.is_empty() && (if w.rounds == 0 { ids } else { &w.waiting }).is_disjoint(checked) {
            return true;
        }
        w.rounds += 1;
        if w.rounds < FULL_SYNC_ROUNDS {
            // A Bot may be pending without a peer pending slot. Follow it only
            // while a user is waiting. Afterwards the ordinary audit takes over.
            for id in state.bots.pending.intersection(ids) {
                if !state.bots.failed.contains(id)
                    && !state.bots.conflicts.contains(id)
                    && !state.failed.contains(id)
                    && !state.conflicts.contains(id)
                {
                    state.retry.insert(id.clone());
                }
            }
            w.waiting = ids.intersection(&state.retry).cloned().collect();
            if !w.waiting.is_empty() {
                return true;
            }
        }
        let _ = w.reply.send(summarize(ids, &w.adopted, state));
        false
    });
}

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
    /// Watched recursively.
    roots: BTreeSet<PathBuf>,
    /// Parents of peers that are watched directly, watched non-recursively so
    /// deleting, recreating or renaming the peer directory is still reported.
    anchors: BTreeSet<PathBuf>,
    discovery: BTreeSet<String>,
    /// Only immediate children of profile and Bot parents matter. These
    /// anchors must never expand into recursive watches of unrelated data.
    inventory_anchors: BTreeSet<String>,
    expected_children: BTreeSet<String>,
    bot_base: Option<String>,
    profile_bases: BTreeSet<String>,
    /// `.skillignore` rules per peer key. A large checkout produces hundreds of
    /// events per peer; re-reading the file for each was pure overhead.
    ignore: BTreeMap<String, Vec<String>>,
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
        match crate::core::local_inventory::watch_roots(store) {
            Ok(roots) => index.add_inventory_roots(roots),
            Err(e) => log::warn!("[live] cannot refresh local discovery paths: {e:#}"),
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
                let central = path == Path::new(&skill.central_path);
                index.add_peer(&path, central);
                index.paths.insert(key(&path), (path, skill.id.clone()));
            }
        }
        Ok(index)
    }

    fn add_inventory_roots(&mut self, roots: crate::core::local_inventory::WatchRoots) {
        self.expected_children
            .extend(roots.expected.iter().map(|p| key(p)));
        self.bot_base = roots.bot_base.as_deref().map(key);
        self.profile_bases
            .extend(roots.profile_bases.iter().map(|p| key(p)));
        for root in roots.recursive {
            if root.is_absolute() && root.parent().is_some() && root.is_dir() {
                self.discovery.insert(key(&root));
                self.roots.insert(root);
            }
        }
        for parent in roots.anchors {
            if parent.is_absolute() && parent.parent().is_some() && parent.is_dir() {
                self.inventory_anchors.insert(key(&parent));
                self.anchors.insert(parent);
            }
        }
    }

    fn is_bot_config(&self, path: &Path) -> bool {
        let Some(parent) = path.parent() else {
            return false;
        };
        path.file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("bot.json"))
            && parent
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(bot_sync::bot_folder)
            && self
                .bot_base
                .as_ref()
                .is_some_and(|base| parent.parent().is_some_and(|p| key(p) == *base))
    }

    fn inventory_structure_changed(&self, paths: &BTreeSet<PathBuf>) -> bool {
        paths.iter().any(|p| {
            let normalized = key(p);
            if self.inventory_anchors.contains(&normalized)
                || self.expected_children.contains(&normalized)
            {
                return true;
            }
            let (Some(parent), Some(name)) = (p.parent(), p.file_name().and_then(|n| n.to_str()))
            else {
                return false;
            };
            let parent = key(parent);
            // A deleted file no longer has metadata. Never treat arbitrary
            // disappearing siblings (journals, locks, temp files) as folders.
            (self.bot_base.as_ref() == Some(&parent) && bot_sync::bot_folder(name))
                || (self.profile_bases.contains(&parent)
                    && crate::core::local_inventory::profile_folder(name))
        })
    }

    /// Watch skill roots, never entire drives or unrelated project parents.
    fn add_peer(&mut self, path: &Path, central: bool) {
        let Some(parent) = path.parent() else {
            return;
        };
        if self.discovery.contains(&key(parent)) || central {
            if parent.parent().is_some() && parent.is_dir() {
                self.roots.insert(parent.to_owned());
            }
            return;
        }
        // A recursive watch attached to the peer itself dies when a tool deletes
        // and recreates or renames the whole directory. The parent reports that;
        // watched non-recursively it stays bounded even for a project or home dir.
        if parent.parent().is_some() && parent.is_dir() {
            self.anchors.insert(parent.to_owned());
        }
        // This is the intended watch set, not a snapshot of existing folders.
        // Keep missing peers across index rebuilds so an anchor can reattach them.
        if !self.roots.contains(parent) {
            self.roots.insert(path.to_owned());
        }
    }

    /// Anchors already inside a recursively watched root add nothing.
    fn uncovered_anchors(&self) -> BTreeSet<PathBuf> {
        self.anchors
            .iter()
            .filter(|a| !self.roots.iter().any(|r| a.starts_with(r)))
            .cloned()
            .collect()
    }

    /// Drop cached rules a batch may have changed: a `.skillignore` that was
    /// created, edited or removed, or a peer directory that was replaced.
    /// Must run over the whole batch before classifying any path in it.
    fn invalidate_ignore(&mut self, batch: &BTreeSet<PathBuf>) {
        for path in batch {
            self.ignore.remove(&key(path));
            if path
                .file_name()
                .is_some_and(|n| n.eq_ignore_ascii_case(".skillignore"))
            {
                if let Some(parent) = path.parent() {
                    self.ignore.remove(&key(parent));
                }
            }
        }
    }

    fn discovery_target(&self, path: &Path) -> Option<(String, String)> {
        let root = path
            .ancestors()
            .find(|p| self.discovery.contains(&key(p)))?;
        let name = path
            .strip_prefix(root)
            .ok()?
            .components()
            .next()?
            .as_os_str()
            .to_str()?;
        Some((key(root), name.to_lowercase()))
    }

    fn classify(&mut self, path: &Path, dirty: &mut BTreeSet<String>) -> bool {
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
                            self.ignore
                                .entry(k)
                                .or_insert_with(|| content_hash::load_ignore_patterns(root)),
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
                    && match rel.components().count() {
                        0 => true,
                        1 => !path.is_file(),
                        2 => rel.file_name().is_some_and(|n| {
                            n.eq_ignore_ascii_case("SKILL.md")
                                || n.eq_ignore_ascii_case(".skillignore")
                        }),
                        _ => false,
                    };
            }
        }
        false
    }
}

/// Query the registry anyway this often, in case the probe misses a change.
const REGISTRY_FORCED: Duration = Duration::from_secs(60);

/// Cheap "has anyone written the registry?" check for the 5-second poll.
///
/// `PRAGMA data_version` changes whenever another connection (another thread of
/// this app, the CLI or sync.py) commits, but only when read on one long-lived
/// connection. It is read-only and holds no lock between statements, so backup
/// restore can still copy over the database file. Any probe error reports a
/// change, so a broken probe degrades to the old query-every-time behavior.
struct RegistryProbe {
    path: PathBuf,
    conn: Option<rusqlite::Connection>,
    version: Option<i64>,
    next_forced: Option<Instant>,
}

impl RegistryProbe {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            conn: None,
            version: None,
            next_forced: None,
        }
    }

    fn changed(&mut self, now: Instant) -> bool {
        let current = self.read();
        let forced = self.next_forced.is_none_or(|at| now >= at);
        if forced {
            self.next_forced = Some(now + REGISTRY_FORCED);
        }
        let changed = current.is_none() || current != self.version;
        self.version = current;
        forced || changed
    }

    fn read(&mut self) -> Option<i64> {
        if self.conn.is_none() {
            self.conn = rusqlite::Connection::open_with_flags(
                &self.path,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
                    | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )
            .map_err(|e| log::warn!("[live] registry probe unavailable: {e}"))
            .ok();
        }
        match self
            .conn
            .as_ref()?
            .query_row("PRAGMA data_version", [], |row| row.get(0))
        {
            Ok(version) => Some(version),
            Err(e) => {
                log::warn!("[live] registry probe failed: {e}");
                self.conn = None;
                None
            }
        }
    }
}

/// Beyond this many dropped paths, the loss is treated as unknown.
const LOST_PATHS: usize = 4096;

/// Events that could not be queued: the queue was full or the batch was at
/// its cap. Kept precise while bounded, so the loss stays scoped.
#[derive(Default)]
struct Lost {
    paths: BTreeSet<PathBuf>,
    structural: BTreeSet<PathBuf>,
    unknown: bool,
}

impl Lost {
    fn record(&mut self, event: &Event) {
        if self.unknown {
            return;
        }
        if self.paths.len() + event.paths.len() > LOST_PATHS {
            self.unknown = true;
            self.paths.clear();
            self.structural.clear();
            return;
        }
        if is_structural(&event.kind) {
            self.structural.extend(event.paths.iter().cloned());
        }
        self.paths.extend(event.paths.iter().cloned());
    }
}

// A poisoned lock still holds valid sets; losing them would only widen a recheck.
fn lock_lost(lost: &Mutex<Lost>) -> MutexGuard<'_, Lost> {
    lost.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn is_structural(kind: &EventKind) -> bool {
    matches!(
        kind,
        EventKind::Create(_) | EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(_))
    )
}

/// Recursive roots that were themselves created, removed or renamed. Their
/// watch handle may point at a deleted or moved directory, or be missing.
fn replaced_roots(structural: &BTreeSet<PathBuf>, roots: &BTreeSet<PathBuf>) -> Vec<PathBuf> {
    let changed: BTreeSet<String> = structural.iter().map(|p| key(p)).collect();
    roots
        .iter()
        .filter(|root| changed.contains(&key(root)))
        .cloned()
        .collect()
}

fn reattach_replaced(
    index: &Index,
    structural: &BTreeSet<PathBuf>,
    watching: &mut BTreeSet<PathBuf>,
    mut attach: impl FnMut(&Path, bool) -> bool,
) -> bool {
    let mut complete = true;
    for path in replaced_roots(structural, &index.roots) {
        let watched = watching.remove(&path);
        if attach(&path, watched) {
            watching.insert(path);
        } else {
            complete = false;
        }
    }
    complete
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
    bots: AutoSyncReport,
    stamps: BTreeMap<String, (u64, bool)>,
    clean: Clean,
    conflicts: BTreeSet<String>,
    retry: BTreeSet<String>,
    failed: BTreeSet<String>,
    candidates: Vec<(String, PathBuf)>,
    /// Changed while the app was closed, found with auto refresh off. Held for
    /// the user instead of dropped: the audit has already stamped them, so a
    /// dropped id would never look changed again.
    deferred: BTreeSet<String>,
}
impl State {
    fn hold_startup_changes(&mut self, dirty: &mut BTreeSet<String>) {
        if !dirty.is_empty() {
            log::info!(
                "[live] auto refresh off: holding {} skills changed while closed",
                dirty.len()
            );
        }
        self.deferred.append(dirty);
    }

    /// Ids about to be synced for another reason are no longer held.
    fn forget_deferred(&mut self, dirty: &BTreeSet<String>) {
        self.deferred.retain(|id| !dirty.contains(id));
    }

    fn release_deferred(&mut self, dirty: &mut BTreeSet<String>) {
        if !self.deferred.is_empty() {
            log::info!(
                "[live] auto refresh on: rechecking {} held skills",
                self.deferred.len()
            );
        }
        dirty.append(&mut self.deferred);
    }

    /// An audit, paused account or overflow forces verification, but is not
    /// evidence of a new edit to a held skill. Real filesystem hints and stamp
    /// changes have already released their own IDs before this step.
    fn filter_deferred(
        &mut self,
        dirty: &mut BTreeSet<String>,
        known: &BTreeSet<String>,
        full: bool,
    ) {
        self.deferred.retain(|id| known.contains(id));
        if full {
            self.release_deferred(dirty);
        } else {
            dirty.retain(|id| !self.deferred.contains(id));
        }
    }

    fn alerts(&self) -> BTreeSet<String> {
        self.failed
            .iter()
            .chain(&self.conflicts)
            .chain(&self.bots.conflicts)
            .chain(&self.bots.failed)
            .chain(self.bots.unavailable.difference(&self.retry))
            .cloned()
            .collect()
    }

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
    ) -> (BTreeSet<String>, BTreeSet<String>) {
        let mut verified = BTreeSet::new();
        let mut adopted_ids = BTreeSet::new();
        self.conflicts
            .retain(|id| skills.iter().any(|s| &s.id == id));
        let mut adopted = 0;
        let mut checked = 0;
        for skill in skills.iter().filter(|s| dirty.contains(&s.id)) {
            checked += 1;
            let id = &skill.id;
            self.retry.remove(id);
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
                    self.conflicts.remove(id);
                    log::warn!("[live] {} sync failed: {e:#}", skill.name);
                }
                Ok(outcome) => {
                    if peer_sync::is_pending(id)
                        || matches!(outcome, ReconcileOutcome::Initialized { .. })
                    {
                        self.conflicts.remove(id);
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
                        adopted_ids.insert(id.clone());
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
        if adopted > 0 {
            let _ = app.emit("skills-updated", ());
        }
        if checked > 0 {
            log::info!(
                "[live] checked={checked} adopted={adopted} pending={} conflicts={}",
                self.retry.len(),
                self.conflicts.len()
            );
        }
        (verified, adopted_ids)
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
            match installer::register_if_idle(store, root, &name) {
                Ok(_) => added.push(name),
                Err(e) if e.to_string().starts_with("SYNC_BUSY|") => {
                    waiting.insert(path, (digest, since));
                }
                Err(e) => log::warn!("[live] central registration {name}: {e:#}"),
            }
        }
        self.pending = waiting;
        Ok(added)
    }
}

fn make_watcher(
    send: mpsc::SyncSender<Msg>,
    dropped_in_watcher: Arc<Mutex<Lost>>,
) -> Option<notify::RecommendedWatcher> {
    notify::recommended_watcher(move |event: notify::Result<Event>| match event {
        Ok(e) if matches!(e.kind, EventKind::Access(_)) => {}
        Ok(e) if !e.need_rescan() && !e.paths.is_empty() && e.paths.len() <= LOST_PATHS => {
            if let Err(
                mpsc::TrySendError::Full(Msg::Fs(e)) | mpsc::TrySendError::Disconnected(Msg::Fs(e)),
            ) = send.try_send(Msg::Fs(e))
            {
                lock_lost(&dropped_in_watcher).record(&e);
            }
        }
        _ => lock_lost(&dropped_in_watcher).unknown = true,
    })
    .map_err(|err| log::warn!("Filesystem watcher unavailable: {err}"))
    .ok()
}

#[cfg(windows)]
fn logical_reads() -> Option<u64> {
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetProcessIoCounters, IO_COUNTERS,
    };
    let mut counts = IO_COUNTERS::default();
    // SAFETY: current-process pseudo-handle, writable stack allocation.
    (unsafe { GetProcessIoCounters(GetCurrentProcess(), &mut counts) } != 0)
        .then_some(counts.ReadTransferCount)
}
#[cfg(not(windows))]
fn logical_reads() -> Option<u64> {
    None
}

fn run<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    store: SkillStore,
    tx: mpsc::SyncSender<Msg>,
    rx: mpsc::Receiver<Msg>,
) {
    let dropped = Arc::new(Mutex::new(Lost::default()));
    let mut watcher: Option<notify::RecommendedWatcher> = None;
    let mut waiters: Vec<Waiter> = Vec::new();
    let cache = app
        .state::<Arc<crate::core::overview::OverviewCache>>()
        .inner()
        .clone();
    let mut watching = BTreeSet::new();
    let mut anchored = BTreeSet::new();
    let mut state = State::default();
    let mut index = Index::default();
    let mut dirty = BTreeSet::new();
    let mut events = BTreeSet::new();
    // Paths created, removed or renamed in the current batch.
    let mut structural = BTreeSet::new();
    let mut next_audit = Instant::now();
    let mut rescan_after = next_audit;
    let mut recovery = false;
    let mut registry_retry = None;
    let mut next_registry_check = Instant::now();
    let mut registry = RegistryProbe::new(store.db_path().to_path_buf());
    let mut membership = Vec::new();
    let mut central_scan = CentralScan::default();
    let mut origin_scan = crate::core::local_adoption::OriginScan::default();
    let mut confirm_at = None;
    let mut retry_at = None;
    let mut flush_at = None;
    let checkpoint = store.db_path().with_file_name("live-v1.cache");
    let mut initial = true;
    let mut filtered_batches = 0u64;
    let mut sources = Vec::new();
    loop {
        let deadline = retry_at
            .into_iter()
            .chain(flush_at)
            .chain(confirm_at)
            .fold(next_audit.min(next_registry_check), Instant::min);
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(Msg::Fs(event)) => {
                if events.len() + event.paths.len() <= 1024 {
                    if is_structural(&event.kind) {
                        structural.extend(event.paths.iter().cloned());
                    }
                    events.extend(event.paths);
                } else {
                    lock_lost(&dropped).record(&event);
                }
                flush_at.get_or_insert_with(|| Instant::now() + QUIET);
                if Instant::now() < deadline.min(flush_at.unwrap()) {
                    continue;
                }
            }
            // A manual request skips the quiet window: the user is waiting.
            Ok(Msg::FullSync(reply)) => {
                waiters.push(Waiter {
                    reply,
                    ids: None,
                    adopted: BTreeSet::new(),
                    rounds: 0,
                    waiting: BTreeSet::new(),
                });
            }
            Err(_) => {}
        }
        // Derived from the queue, not this wake-up: a request survives a pass
        // that bailed out early (registry unavailable) until it is scheduled.
        let full = waiters.iter().any(|w| w.ids.is_none());
        let now = Instant::now();
        if let Some(at) = registry_retry {
            if now < at {
                // Keep collecting hints without polling a broken DB on each event.
                flush_at = Some(at);
                retry_at = retry_at.map(|_| at);
                confirm_at = confirm_at.map(|_| at);
                next_registry_check = at;
                continue;
            }
            registry_retry = None;
        }
        // Dropped events with known paths are classified like any other event,
        // so only their own skills are rechecked. Only an unknown loss (watcher
        // error, rescan request, too many paths) falls back to the whole library.
        let lost = {
            let mut dropped = lock_lost(&dropped);
            let unknown = now >= rescan_after && std::mem::take(&mut dropped.unknown);
            let paths = std::mem::take(&mut dropped.paths);
            let moved = std::mem::take(&mut dropped.structural);
            if !unknown && !paths.is_empty() {
                log::info!("[live] rechecking {} dropped event paths", paths.len());
                events.extend(paths);
                structural.extend(moved);
                flush_at.get_or_insert(now);
            }
            unknown
        };
        // Re-index newly assigned peers without waiting for the five-minute audit.
        // This also picks up assignments made by the standalone CLI.
        let mut changed = false;
        if now >= next_registry_check {
            next_registry_check = now + Duration::from_secs(5);
            if registry.changed(now) {
                if let Ok(keys) = store.membership() {
                    changed = keys != membership;
                    membership = keys;
                }
                if !state.deferred.is_empty()
                    && stale_copies::auto_refresh_stale_copies_enabled(&store)
                {
                    state.release_deferred(&mut dirty);
                }
            }
        }
        if lost {
            rescan_after = now + WATCH_RETRY;
            recovery = true;
            // Unknown loss could include replacement of any root or anchor.
            watcher = None;
            watching.clear();
            anchored.clear();
            index.ignore.clear();
        }
        let mut audit = initial || now >= next_audit || recovery || changed || full;
        let confirm = confirm_at.is_some_and(|at| now >= at);
        let mut discovery = audit || confirm;
        let mut topology = false;
        let mut identity = false;
        let mut names = BTreeSet::new();
        let mut roots_changed = BTreeSet::new();
        let flush = flush_at.is_some_and(|t| now >= t);
        if lost || flush {
            cache.invalidate(&events, lost);
        }
        if flush {
            flush_at = None;
            // Match against the intended roots, not the live watches: a root
            // deleted earlier is no longer watched and must re-attach once the
            // parent anchor reports it was recreated.
            let replaced = std::mem::take(&mut structural);
            if index.inventory_structure_changed(&replaced) {
                topology = true;
                discovery = true;
                for anchor in replaced_roots(&replaced, &anchored) {
                    anchored.remove(&anchor);
                    if let Some(ref mut w) = watcher {
                        let _ = w.unwatch(&anchor);
                    }
                }
            }
            if let Some(ref mut w) = watcher {
                let complete =
                    reattach_replaced(&index, &replaced, &mut watching, |root, watched| {
                        if watched {
                            let _ = w.unwatch(root);
                        }
                        root.is_dir() && w.watch(root, RecursiveMode::Recursive).is_ok()
                    });
                if !complete {
                    next_audit = next_audit.min(now + WATCH_RETRY);
                }
            }
            let batch = std::mem::take(&mut events);
            identity = batch.iter().any(|p| index.is_bot_config(p));
            discovery |= identity;
            index.invalidate_ignore(&batch);
            for path in batch {
                if index.classify(&path, &mut dirty) {
                    discovery = true;
                    if let Some((root, name)) = index.discovery_target(&path) {
                        names.insert(name);
                        roots_changed.insert(root);
                    } else {
                        topology = true;
                    }
                }
            }
        }
        if retry_at.is_some_and(|t| now >= t) {
            dirty.append(&mut state.retry);
            retry_at = None;
        }
        if !audit && !discovery && dirty.is_empty() {
            if flush {
                filtered_batches = filtered_batches.saturating_add(1);
            }
            continue;
        }
        let started = Instant::now();
        let before_reads = logical_reads();
        let reason = if initial {
            "startup"
        } else if full {
            "manual"
        } else if recovery {
            "recovery"
        } else if changed {
            "registry"
        } else if audit {
            "audit"
        } else if topology {
            "structure"
        } else if identity {
            "identity"
        } else if !names.is_empty() {
            "discovery"
        } else if confirm {
            "confirm"
        } else if flush {
            "event"
        } else {
            "retry"
        };
        let central = crate::core::central_repo::resolve_central_repo_path(&app, &store).ok();
        if discovery {
            confirm_at = None;
            if let Some(root) = central.as_deref() {
                if audit
                    || topology
                    || roots_changed.contains(&key(root))
                    || !central_scan.pending.is_empty()
                {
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
                let only = (!(audit || topology || identity)).then_some(&names);
                match origin_scan.observe(&store, root, now, CONFIRM, only) {
                    Ok(count) if count > 0 => {
                        log::info!(
                            "[live] registered {count} local skills at their original locations"
                        );
                        audit = true;
                        changed = true;
                    }
                    Ok(_) => {}
                    Err(err) => log::warn!("[live] local discovery failed: {err:#}"),
                }
                if origin_scan.waiting() {
                    confirm_at = Some(Instant::now() + CONFIRM);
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
                next_audit = Instant::now() + WATCH_RETRY;
                registry_retry = Some(next_audit);
                continue;
            }
        };
        let rebuild = audit || topology || identity;
        if rebuild {
            if let Ok(roots) = onboarding::live_roots(&store) {
                sources = roots;
            }
            index = match Index::load(&store, &skills, &sources) {
                Ok(next) => next,
                Err(err) => {
                    log::warn!("[live] peer index unavailable: {err:#}");
                    next_audit = Instant::now() + WATCH_RETRY;
                    registry_retry = Some(next_audit);
                    continue;
                }
            };
            if let Some(root) = central.filter(|p| installer::check_central(p).is_ok()) {
                index.discovery.insert(key(&root));
                index.roots.insert(root);
            }
            if watcher.is_none() && audit {
                watcher = make_watcher(tx.clone(), dropped.clone());
            }
            if let Some(ref mut w) = watcher {
                for path in watching.difference(&index.roots) {
                    let _ = w.unwatch(path);
                }
                watching.retain(|p| index.roots.contains(p));
                let anchors = index.uncovered_anchors();
                for path in anchored.difference(&anchors) {
                    let _ = w.unwatch(path);
                }
                anchored.retain(|p| anchors.contains(p));
                for path in &anchors {
                    if !anchored.contains(path)
                        && w.watch(path, RecursiveMode::NonRecursive).is_ok()
                    {
                        anchored.insert(path.clone());
                    }
                }
                // Arm parents before probing children, closing the creation race.
                for path in &index.roots {
                    if !watching.contains(path)
                        && path.is_dir()
                        && w.watch(path, RecursiveMode::Recursive).is_ok()
                    {
                        watching.insert(path.clone());
                    }
                }
                if watching.len() != index.roots.len() || anchored.len() != anchors.len() {
                    next_audit = next_audit.min(now + WATCH_RETRY);
                }
            }
        }
        if discovery && !app.webview_windows().is_empty() {
            // Also refresh on a periodic audit after missed events. The UI
            // queries metadata on demand; a tray-only app has no list to fill.
            let _ = app.emit("local-inventory-changed", ());
            if let Err(e) = state.discover(&app, &store, &sources) {
                log::warn!("Discovery failed: {e}");
            }
        }
        let known: BTreeSet<_> = skills.iter().map(|s| s.id.clone()).collect();
        let previous_alerts = state.alerts();
        if audit {
            state.audit(&index, &mut dirty);
            if initial && !recovery {
                state.restore(&checkpoint, &index, &mut dirty);
            }
            state.forget_deferred(&dirty);
            if recovery {
                dirty.extend(known.iter().cloned());
                recovery = false;
            }
            // The clean checkpoint predates any engine change. Recheck paused
            // copies against their saved fingerprint even if mtimes match.
            if let Ok(paused) = store.paused_bot_skills() {
                dirty.extend(paused);
            }
            next_audit = Instant::now()
                + if watcher.is_some()
                    && watching.len() == index.roots.len()
                    && anchored.len() == index.uncovered_anchors().len()
                {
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
        } else {
            state.forget_deferred(&dirty);
        }
        if full {
            dirty.extend(known.iter().cloned());
            for w in waiters.iter_mut().filter(|w| w.ids.is_none()) {
                w.ids = Some(known.clone());
            }
        }
        // An explicit request is the user's go-ahead even with auto refresh off.
        if initial && !full && !stale_copies::auto_refresh_stale_copies_enabled(&store) {
            state.hold_startup_changes(&mut dirty);
        }
        initial = false;
        state.filter_deferred(&mut dirty, &known, full);
        publish_deferred(&app, &state.deferred);
        if !dirty.is_empty() {
            let (verified, adopted) = state.sync(&app, &store, &skills, &dirty);
            for w in &mut waiters {
                if let Some(ids) = &w.ids {
                    w.adopted
                        .extend(adopted.iter().filter(|id| ids.contains(*id)).cloned());
                }
            }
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
        }
        // Collect outcomes before replying. A metadata-only confirmation
        // with no registration or peer work has no Bot writes to perform.
        if rebuild || !dirty.is_empty() {
            let report = if rebuild {
                bot_sync::auto_sync_report(&store, &state.deferred)
            } else {
                bot_sync::auto_sync_report_for_skills(&store, &state.deferred, &dirty, &state.bots)
            };
            match report {
                Ok(report) => state.bots = report,
                Err(e) => {
                    log::warn!("[bots] automatic sync: {e:#}");
                    state.bots.check_failed = true;
                }
            }
        }
        let elapsed = started.elapsed().as_millis();
        if rebuild || elapsed >= 250 || log::log_enabled!(log::Level::Debug) {
            let reads = before_reads
                .zip(logical_reads())
                .map_or_else(|| "n/a".into(), |(a, b)| b.saturating_sub(a).to_string());
            log::info!("[live] reason={reason} rebuild={rebuild} names={} dirty={} elapsed_ms={elapsed} process_read_bytes={reads} filtered_batches={filtered_batches}", names.len(), dirty.len());
            filtered_batches = 0;
        }
        let alerts = state.alerts();
        if alerts != previous_alerts {
            crate::update_tray_alert(&app, !alerts.is_empty());
            if !alerts.is_subset(&previous_alerts) {
                crate::notify_sync_conflict(&app, alerts.len());
            }
            let _ = app.emit("skills-updated", ());
        }
        settle_waiters(&mut waiters, &mut state, &dirty);
        dirty.clear();
        if !state.retry.is_empty() && retry_at.is_none() {
            retry_at = Some(Instant::now() + CONFIRM);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|s| s.to_string()).collect()
    }

    fn waiter(ids: Option<BTreeSet<String>>) -> (Waiter, mpsc::Receiver<FullSyncReport>) {
        let (reply, rx) = mpsc::channel();
        (
            Waiter {
                reply,
                ids,
                adopted: BTreeSet::new(),
                rounds: 0,
                waiting: BTreeSet::new(),
            },
            rx,
        )
    }

    #[test]
    fn dropped_events_stay_scoped_until_the_cap() {
        use notify::event::{CreateKind, DataChange};
        let mut lost = Lost::default();
        let edit = Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Any)))
            .add_path(PathBuf::from("/skills/a/SKILL.md"));
        let created =
            Event::new(EventKind::Create(CreateKind::Folder)).add_path(PathBuf::from("/skills/b"));
        lost.record(&edit);
        lost.record(&created);
        assert!(!lost.unknown);
        assert_eq!(lost.paths.len(), 2);
        assert_eq!(
            lost.structural,
            BTreeSet::from([PathBuf::from("/skills/b")])
        );

        let mut flood = Event::new(EventKind::Modify(ModifyKind::Any));
        for i in 0..LOST_PATHS {
            flood = flood.add_path(PathBuf::from(format!("/skills/c/{i}")));
        }
        lost.record(&flood);
        assert!(lost.unknown);
        assert!(lost.paths.is_empty() && lost.structural.is_empty());
        lost.record(&edit);
        assert!(
            lost.paths.is_empty(),
            "once unknown, stays unknown until taken"
        );
    }

    #[test]
    fn cached_ignore_rules_follow_skillignore_edits() {
        let tmp = tempfile::tempdir().unwrap();
        let peer = tmp.path().join("a");
        std::fs::create_dir(&peer).unwrap();
        std::fs::write(peer.join("SKILL.md"), "demo").unwrap();
        std::fs::write(peer.join(".skillignore"), "local\n").unwrap();
        let mut index = Index::default();
        index.paths.insert(key(&peer), (peer.clone(), "a".into()));
        let private = peer.join("local").join("x");
        let mut dirty = BTreeSet::new();
        index.classify(&private, &mut dirty);
        assert!(dirty.is_empty());
        // Cached: the file is not re-read for every event.
        std::fs::write(peer.join(".skillignore"), "").unwrap();
        index.classify(&private, &mut dirty);
        assert!(dirty.is_empty());
        // The rule file's own event invalidates before the batch is classified,
        // even when it sorts after other paths of the same peer.
        let batch = BTreeSet::from([private.clone(), peer.join(".skillignore")]);
        index.invalidate_ignore(&batch);
        index.classify(&private, &mut dirty);
        assert_eq!(dirty, ids(&["a"]));
    }

    #[test]
    fn registry_probe_reports_other_connections_and_forces_a_periodic_check() {
        let tmp = tempfile::tempdir().unwrap();
        let store = SkillStore::new(tmp.path().join("test.db"));
        store.ensure_schema().unwrap();
        let mut probe = RegistryProbe::new(store.db_path().to_path_buf());
        let start = Instant::now();
        assert!(probe.changed(start), "the first check always queries");
        assert!(!probe.changed(start + Duration::from_secs(5)));
        store.set_setting("probe_test", "1").unwrap();
        assert!(probe.changed(start + Duration::from_secs(10)));
        assert!(!probe.changed(start + Duration::from_secs(15)));
        assert!(probe.changed(start + REGISTRY_FORCED));

        let mut missing = RegistryProbe::new(tmp.path().join("missing").join("x.db"));
        assert!(missing.changed(start));
        assert!(missing.changed(start + Duration::from_secs(5)));
    }

    #[test]
    fn startup_changes_with_auto_refresh_off_are_held_not_dropped() {
        let mut state = State::default();
        let mut dirty = ids(&["a", "b", "c"]);
        state.hold_startup_changes(&mut dirty);
        assert!(dirty.is_empty());
        assert_eq!(state.deferred, ids(&["a", "b", "c"]));
        // A later edit to a held skill syncs it the normal way.
        state.forget_deferred(&ids(&["b"]));
        assert_eq!(state.deferred, ids(&["a", "c"]));
        // Turning auto refresh back on rechecks the rest.
        state.release_deferred(&mut dirty);
        assert_eq!(dirty, ids(&["a", "c"]));
        assert!(state.deferred.is_empty());
    }

    #[test]
    fn full_queue_or_stopped_worker_rejects_the_request_without_waiting() {
        let (tx, rx) = mpsc::sync_channel(1);
        let live = LiveSync {
            tx,
            in_flight: Mutex::new(()),
            deferred: Mutex::default(),
        };
        assert!(live
            .tx
            .try_send(Msg::Fs(Event::new(EventKind::Any)))
            .is_ok());
        assert!(request_report(&live)
            .unwrap_err()
            .to_string()
            .starts_with("SYNC_BUSY|"));
        drop(rx);
        assert!(request_report(&live)
            .unwrap_err()
            .to_string()
            .starts_with("SYNC_UNAVAILABLE|"));
    }

    #[test]
    fn paused_or_rescan_hints_do_not_release_held_skills() {
        let mut state = State::default();
        let mut dirty = ids(&["a", "b", "deleted"]);
        state.hold_startup_changes(&mut dirty);
        let known = ids(&["a", "b", "other"]);
        dirty.insert("b".into()); // actual file edit
        state.forget_deferred(&dirty);
        dirty.extend(known.iter().cloned()); // loss or repeated paused-account audit
        state.filter_deferred(&mut dirty, &known, false);
        assert_eq!(state.deferred, ids(&["a"]));
        assert_eq!(dirty, ids(&["b", "other"]));
        state.filter_deferred(&mut dirty, &known, true);
        assert_eq!(dirty, known);
        assert!(state.deferred.is_empty());
    }

    #[test]
    fn missing_peer_recreation_rearms_across_batches_and_index_reloads() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let peer = temp.path().join("demo");
        let reload = || {
            let mut index = Index::default();
            index.add_peer(&peer, false);
            index.paths.insert(key(&peer), (peer.clone(), "s".into()));
            index
        };
        let mut index = reload();
        let mut watching = BTreeSet::new();
        let paths = BTreeSet::from([peer.clone()]);
        for _ in 0..2 {
            std::fs::create_dir(&peer)?;
            std::fs::write(peer.join("SKILL.md"), "created before reattach")?;
            let mut lost = Lost::default();
            lost.record(
                &Event::new(EventKind::Create(notify::event::CreateKind::Folder))
                    .add_path(peer.clone()),
            );
            assert!(reattach_replaced(
                &index,
                &lost.structural,
                &mut watching,
                |root, was_attached| {
                    assert!(!was_attached);
                    root.is_dir()
                }
            ));
            assert_eq!(watching, paths);
            let mut dirty = BTreeSet::new();
            for path in lost.paths {
                index.classify(&path, &mut dirty);
            }
            assert_eq!(dirty, ids(&["s"]));
            // A failed replacement attach must also switch to the short audit.
            assert!(!reattach_replaced(
                &index,
                &paths,
                &mut watching,
                |_, previously_watched| {
                    assert!(previously_watched);
                    false
                }
            ));
            assert!(watching.is_empty());
            std::fs::remove_file(peer.join("SKILL.md"))?;
            std::fs::remove_dir(&peer)?;
            assert!(!reattach_replaced(
                &index,
                &paths,
                &mut watching,
                |root, _| root.is_dir()
            ));
            index = reload();
        }
        Ok(())
    }

    #[test]
    fn parent_watch_ignores_journal_churn_but_detects_missing_roots_and_new_profiles() {
        let parent = PathBuf::from("base");
        let mut index = Index::default();
        index.add_inventory_roots(crate::core::local_inventory::WatchRoots {
            expected: BTreeSet::from([parent.join("nested")]),
            profile_bases: BTreeSet::from([parent.clone()]),
            ..Default::default()
        });
        let trigger =
            |name: &str| index.inventory_structure_changed(&BTreeSet::from([parent.join(name)]));
        assert!(!trigger("journal-wal"));
        assert!(!trigger("browser.tmp"));
        assert!(trigger("nested"));
        assert!(trigger("Profile 42"));
        assert!(trigger("Default"));
    }

    #[test]
    fn inventory_watch_is_bounded_and_never_schedules_unmanaged_copies() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let bots = tmp.path().join("bots");
        let root = bots.join("alpha/skills");
        std::fs::create_dir_all(&root)?;
        let mut index = Index::default();
        index.add_inventory_roots(crate::core::local_inventory::WatchRoots {
            recursive: vec![root.clone()],
            anchors: vec![bots.clone(), root.clone()],
            expected: BTreeSet::from([bots.join("beta")]),
            bot_base: Some(bots.clone()),
            ..Default::default()
        });
        assert_eq!(index.uncovered_anchors(), BTreeSet::from([bots.clone()]));
        assert_eq!(index.roots, BTreeSet::from([root.clone()]));
        let mut dirty = BTreeSet::new();
        assert!(index.classify(&root.join("demo/SKILL.md"), &mut dirty));
        assert!(!index.classify(&root.join("demo/private/data"), &mut dirty));
        assert!(!index.classify(&bots.join("alpha/chats/session"), &mut dirty));
        assert!(index.inventory_structure_changed(&BTreeSet::from([bots.join("beta")])));
        assert!(!index.inventory_structure_changed(&BTreeSet::from([
            bots.join("removed.tmp"),
            bots.join("state.db-wal")
        ])));
        assert!(index.inventory_structure_changed(&BTreeSet::from([bots.join("bot-24")])));
        assert!(index.is_bot_config(&bots.join("bot-24/bot.json")));
        assert!(!index.is_bot_config(&bots.join("bot-24/chats/bot.json")));
        assert_eq!(
            index.discovery_target(&root.join("Demo/SKILL.md")),
            Some((key(&root), "demo".into()))
        );
        assert!(!index.inventory_structure_changed(&BTreeSet::from([bots.join("beta/chats")])));
        assert!(dirty.is_empty());
        Ok(())
    }

    #[test]
    fn directly_watched_peers_get_a_bounded_parent_anchor() {
        let tmp = tempfile::tempdir().unwrap();
        let tool = tmp.path().join("tool").join("skills");
        let peer = tool.join("demo");
        std::fs::create_dir_all(&peer).unwrap();
        let missing = tool.join("gone");
        let discovered_root = tmp.path().join("discovered");
        let discovered = discovered_root.join("demo");
        std::fs::create_dir_all(&discovered).unwrap();
        let mut index = Index::default();
        index.discovery.insert(key(&discovered_root));
        index.add_peer(&peer, false);
        index.add_peer(&missing, false);
        index.add_peer(&discovered, false);
        assert!(index.roots.contains(&peer));
        assert!(index.roots.contains(&missing));
        assert!(index.roots.contains(&discovered_root));
        // One non-recursive anchor covers both peers, so recreating the missing
        // one is reported too. Discovery roots are already watched recursively.
        assert_eq!(index.uncovered_anchors(), BTreeSet::from([tool.clone()]));
        index.roots.insert(tmp.path().join("tool"));
        assert!(index.uncovered_anchors().is_empty());
    }

    #[test]
    fn only_structural_changes_of_a_watched_root_trigger_rewatch() {
        let root = PathBuf::from("/skills/demo");
        let roots = BTreeSet::from([root.clone(), PathBuf::from("/skills/other")]);
        let structural = BTreeSet::from([root.clone(), PathBuf::from("/skills/demo/SKILL.md")]);
        assert_eq!(replaced_roots(&structural, &roots), vec![root]);
        assert!(replaced_roots(&BTreeSet::new(), &roots).is_empty());
    }

    #[test]
    fn full_sync_report_puts_each_skill_in_exactly_one_bucket() {
        let mut state = State::default();
        // A failure is also recorded as needing review; it must count once, as failed.
        state.failed.insert("a".into());
        state.conflicts.insert("a".into());
        state.conflicts.insert("b".into());
        state.retry.insert("c".into());
        let adopted = ids(&["c", "d"]);
        assert_eq!(
            summarize(&ids(&["a", "b", "c", "d", "e"]), &adopted, &state),
            FullSyncReport {
                adopted: 1,
                unchanged: 1,
                pending: 1,
                conflicts: 1,
                failed: 1,
                ..Default::default()
            }
        );
    }

    #[test]
    fn bot_outcomes_take_precedence_once_per_skill_and_keep_unknown_separate() {
        let mut state = State::default();
        state.conflicts.insert("a".into());
        state.bots = AutoSyncReport {
            failed: ids(&["a", "b"]),
            unavailable: ids(&["c", "d"]),
            conflicts: ids(&["b", "c"]),
            pending: ids(&["c", "d"]),
            offline: 2,
            skipped: 1,
            check_failed: true,
        };
        let report = summarize(
            &ids(&["a", "b", "c", "d", "e", "f"]),
            &ids(&["a", "e"]),
            &state,
        );
        assert_eq!(
            report,
            FullSyncReport {
                failed: 2,
                conflicts: 1,
                pending: 1,
                adopted: 1,
                unchanged: 1,
                offline_bots: 2,
                skipped_bots: 1,
                bot_check_failed: true,
            }
        );
        let text = report.tray_summary();
        assert!(text.contains("2 个 Bot 离线或未发现") && text.contains("跳过 1 项 Bot 检查"));
        assert!(text.contains("Bot 检查未完成") && !text.contains("同步完成"));
        let json = serde_json::to_value(report).unwrap();
        assert_eq!(json["offlineBots"], 2);
        assert_eq!(json["skippedBots"], 1);
        assert_eq!(json["botCheckFailed"], true);
    }

    #[test]
    fn bot_only_pending_waits_for_recheck_without_an_endless_retry() {
        let mut state = State::default();
        state.bots.pending = ids(&["a"]);
        let (w, rx) = waiter(Some(ids(&["a", "b"])));
        let mut waiters = vec![w];
        for _ in 1..FULL_SYNC_ROUNDS {
            state.retry.clear();
            settle_waiters(&mut waiters, &mut state, &ids(&["a"]));
            assert_eq!(state.retry, ids(&["a"]));
            settle_waiters(&mut waiters, &mut state, &ids(&["b"]));
            assert!(rx.try_recv().is_err());
        }
        state.retry.clear();
        settle_waiters(&mut waiters, &mut state, &ids(&["a"]));
        assert_eq!(rx.try_recv().unwrap().pending, 1);
        assert!(state.retry.is_empty() && waiters.is_empty());
    }

    #[test]
    fn full_sync_waits_for_stability_confirmation_before_reporting() {
        let mut state = State::default();
        state.retry.insert("a".into());
        let (w, rx) = waiter(Some(ids(&["a", "b"])));
        let mut waiters = vec![w];
        // A wake-up that synced nothing never counts as a round.
        settle_waiters(&mut waiters, &mut state, &BTreeSet::new());
        settle_waiters(&mut waiters, &mut state, &ids(&["a"]));
        assert_eq!(waiters.len(), 1);
        assert!(rx.try_recv().is_err());
        state.retry.clear();
        waiters[0].adopted.insert("a".into());
        settle_waiters(&mut waiters, &mut state, &ids(&["a"]));
        assert!(waiters.is_empty());
        assert_eq!(
            rx.try_recv().unwrap(),
            FullSyncReport {
                adopted: 1,
                unchanged: 1,
                ..Default::default()
            }
        );
    }

    #[test]
    fn full_sync_reports_still_pending_after_bounded_rounds() {
        let mut state = State::default();
        state.retry.insert("a".into());
        let (w, rx) = waiter(Some(ids(&["a"])));
        let mut waiters = vec![w];
        for _ in 1..FULL_SYNC_ROUNDS {
            settle_waiters(&mut waiters, &mut state, &ids(&["a"]));
        }
        assert_eq!(waiters.len(), 1);
        settle_waiters(&mut waiters, &mut state, &ids(&["a"]));
        assert!(waiters.is_empty());
        assert_eq!(rx.try_recv().unwrap().pending, 1);

        // An empty library answers at once; an unscheduled request keeps waiting.
        let (empty, empty_rx) = waiter(Some(BTreeSet::new()));
        let (queued, _queued_rx) = waiter(None);
        let mut waiters = vec![empty, queued];
        settle_waiters(&mut waiters, &mut state, &BTreeSet::new());
        assert_eq!(empty_rx.try_recv().unwrap(), FullSyncReport::default());
        assert_eq!(waiters.len(), 1);
        assert!(waiters[0].ids.is_none());
    }

    #[test]
    fn tray_summary_mentions_only_non_empty_problem_buckets() {
        let done = FullSyncReport {
            adopted: 2,
            unchanged: 5,
            ..Default::default()
        };
        assert_eq!(done.tray_summary(), "同步完成：采纳 2 个，无变化 5 个");
        let mixed = FullSyncReport {
            pending: 1,
            conflicts: 2,
            failed: 3,
            ..done
        };
        assert_eq!(
            mixed.tray_summary(),
            "同步结果：采纳 2 个，无变化 5 个；1 个待复核；2 个需要你处理；3 个失败"
        );
    }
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
