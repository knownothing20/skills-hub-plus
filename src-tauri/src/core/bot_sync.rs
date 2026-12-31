//! Provider-independent assignments: verified native copies and legacy references.
#[path = "bot_native.rs"]
mod native;
pub(crate) use native::{removable, PRIVATE};
pub use native::{verify_target, TOOL};
#[path = "orca.rs"]
mod orca;
#[path = "bot_runtime.rs"]
mod runtime;
#[path = "bot_runtime_health.rs"]
mod runtime_health;
#[path = "bot_visibility.rs"]
mod visibility;
use super::managed_folders::{self, Folder, Kind};
use super::{
    central_repo,
    installer::parse_skill_md,
    safe_fs,
    skill_metadata::version_from_frontmatter,
    skill_store::{SkillRecord, SkillStore},
};
use anyhow::{ensure, Context, Result};
pub(crate) use orca::bot_folder;
pub(super) use orca::watch_bot_roots;
pub use runtime::{runtime_manifest, RuntimeManifest};
pub use runtime_health::{runtime_health, RuntimeHealth};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap as Map, BTreeSet as Set},
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
};
pub use visibility::{acknowledge_engines, engine_view, EngineView};

const KEY: &str = "orca_assignments_v1";
static LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Rules {
    follow: bool,
    include: Set<String>,
    exclude: Set<String>,
}

impl Rules {
    fn wants(&self, id: &str, shared: &Set<String>) -> bool {
        self.include.contains(id)
            || (self.follow && shared.contains(id) && !self.exclude.contains(id))
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Policy {
    revision: u64,
    shared: Set<String>,
    bots: Map<String, Rules>,
    // SHA-256 of the exact entry last written and verified by Hub, per Bot and filename.
    owned: Map<String, Map<String, String>>,
    native: Set<String>,
    defaults: Map<String, Set<PathBuf>>,
    // Stable identity -> engine used to generate a pre-2.7 opaque assignment ID.
    // Preserve existing target IDs, pause receipts and session tracking keys.
    #[serde(skip_serializing_if = "Map::is_empty")]
    legacy_engines: Map<String, String>,
}

#[derive(Deserialize)]
#[serde(tag = "scope", rename_all = "lowercase")]
pub enum Change {
    Shared {
        revision: u64,
        skills: Set<String>,
    },
    Defaults {
        revision: u64,
        provider: String,
        follow: bool,
    },
    Bot {
        #[serde(default = "native_default")]
        native: bool,
        revision: u64,
        key: String,
        rules: Rules,
    },
}

fn native_default() -> bool {
    true
}

#[derive(Serialize)]
pub struct Bot {
    native: bool,
    pub(super) provider: String,
    manual: bool,
    #[serde(skip)]
    source: SourceKind,
    #[serde(skip)]
    legacy: Option<(String, String)>,
    pub(super) key: String,
    pub(super) name: String,
    folder: String,
    engine: String,
    rules: Rules,
    pub(super) local: Map<String, PathBuf>,
    states: Map<String, &'static str>,
    #[serde(skip)]
    pub(super) root: PathBuf,
}

#[derive(Serialize)]
struct Source {
    id: String,
    name: String,
    version: Option<String>,
    codex: bool,
    ready: bool,
    folder_ready: bool,
    #[serde(skip)]
    enabled: bool,
    #[serde(skip)]
    entry: Option<String>,
    #[serde(skip)]
    folder_entry: Option<String>,
}

#[derive(Serialize)]
pub struct Overview {
    revision: u64,
    shared: Set<String>,
    defaults: Vec<String>,
    skills: Vec<Source>,
    bots: Vec<Bot>,
    skipped: usize,
    offline: usize,
}

enum SourceKind {
    Native(fn(&Bot) -> Result<()>),
    Directory(Folder),
}

type Discovery = fn(&Path, &Policy, Option<&Set<String>>) -> Result<(Vec<Bot>, usize)>;
const PROVIDERS: &[Discovery] = &[orca::discover];

fn discover(
    store: &SkillStore,
    home: &Path,
    policy: &Policy,
    keys: Option<&Set<String>>,
) -> Result<(Vec<Bot>, usize)> {
    let mut bots = vec![];
    let mut skipped = 0;
    for provider in PROVIDERS {
        match provider(home, policy, keys) {
            Ok((found, n)) => {
                bots.extend(found);
                skipped += n;
            }
            Err(e) => {
                log::warn!("Bot provider unavailable: {e}");
                skipped += 1;
            }
        }
    }
    for folder in managed_folders::load(store)?
        .into_iter()
        .filter(|f| f.kind == Kind::Bot && keys.is_none_or(|keys| keys.contains(&f.key)))
    {
        if folder.check().is_err() {
            skipped += 1;
            continue;
        }
        let local = if keys.is_none() {
            super::local_inventory::plain_skill_dirs(&folder.root)
                .into_iter()
                .filter_map(|path| Some((path.file_name()?.to_str()?.to_owned(), path)))
                .collect()
        } else {
            Map::new()
        };
        bots.push(Bot {
            native: false,
            key: folder.key.clone(),
            legacy: None,
            manual: true,
            provider: folder.provider.clone(),
            name: folder.name.clone(),
            folder: folder
                .root
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            engine: String::new(),
            rules: policy.bots.get(&folder.key).cloned().unwrap_or_default(),
            local,
            states: Map::new(),
            root: folder.root.clone(),
            source: SourceKind::Directory(folder),
        });
    }
    Ok((bots, skipped))
}

pub(super) fn inventory_bots(store: &SkillStore, home: &Path) -> Result<Vec<Bot>> {
    let raw = store.get_setting(KEY)?;
    let policy = serde_json::from_str(raw.as_deref().unwrap_or("{}"))?;
    let (mut bots, _) = discover(store, home, &policy, None)?;
    for bot in &mut bots {
        bot.native = permits_adoption(&policy, &bot.key);
        if let Some(owned) = policy.owned.get(&bot.key) {
            for alias in owned.keys() {
                bot.local.remove(alias);
            }
        }
    }
    Ok(bots)
}

fn permits_adoption(policy: &Policy, key: &str) -> bool {
    !policy.owned.contains_key(key)
        && (!policy.bots.contains_key(key) || policy.native.contains(key))
}

pub(super) fn can_adopt_inventory(bot: &Bot) -> bool {
    bot.native
}

pub(super) fn can_adopt_bot_name(name: &str) -> bool {
    valid_name(name)
}

/// Build only the selected grant. The caller commits it by compare-and-swap
/// alongside the new Skill and peer, never by running a global Bot sync.
pub(super) fn adoption_policy(
    store: &SkillStore,
    key: &str,
    root: &Path,
    name: &str,
    id: &str,
) -> Result<(&'static str, Option<String>, String)> {
    ensure!(valid_name(name), "Invalid Bot skill name");
    let raw = store.get_setting(KEY)?;
    let mut policy: Policy = serde_json::from_str(raw.as_deref().unwrap_or("{}"))?;
    ensure!(permits_adoption(&policy, key), "LEGACY_BOT_ASSIGNMENT");
    ensure!(
        !policy.bots.get(key).is_some_and(|r| r.exclude.contains(id)),
        "BOT_EXCLUDED"
    );
    if let Some(folder) = managed_folders::load(store)?
        .into_iter()
        .find(|f| f.kind == Kind::Bot && f.key == key)
    {
        ensure!(folder.root == root, "Folder changed");
        folder.check()?;
    } else {
        // Existing engine-specific receipts remain verifiable by verify_target.
        // New assignments must work under any Orca engine.
        ensure!(
            !orca::verify_root(root, key, &policy)?,
            "ORCA_NATIVE_ROOT_REQUIRED"
        );
    }
    policy.native.insert(key.to_owned());
    policy
        .bots
        .entry(key.to_owned())
        .or_default()
        .include
        .insert(id.to_owned());
    policy.revision += 1;
    Ok((KEY, raw, serde_json::to_string(&policy)?))
}

pub(super) fn lock() -> Result<std::sync::MutexGuard<'static, ()>> {
    LOCK.lock().map_err(|_| anyhow::anyhow!("Bot sync busy"))
}

pub(super) fn forget_empty(store: &SkillStore, key: &str) -> Result<()> {
    let Some(raw) = store.get_setting(KEY)? else {
        return Ok(());
    };
    let mut policy: Policy = serde_json::from_str(&raw)?;
    ensure!(
        !policy.owned.contains_key(key)
            && !store
                .list_skill_targets_by_tool(TOOL)?
                .iter()
                .any(|t| t.instance == key)
            && !policy
                .bots
                .get(key)
                .is_some_and(|r| r.follow || !r.include.is_empty()),
        "FOLDER_ASSIGNED"
    );
    policy.native.remove(key);
    if policy.bots.remove(key).is_some() {
        policy.revision += 1;
        store.set_setting(KEY, &serde_json::to_string(&policy)?)?;
    }
    Ok(())
}

fn hash(bytes: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn plain(path: &Path, directory: bool) -> Result<()> {
    let meta = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(meta.file_attributes() & 0x400 == 0, "Redirected Orca path");
    }
    ensure!(
        if directory {
            meta.is_dir()
        } else {
            meta.is_file()
        },
        "Unexpected Orca path type"
    );
    Ok(())
}

fn valid_name(name: &str) -> bool {
    name.len() <= 60
        && name.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        })
}

fn descriptor(
    baseline: Option<&String>,
    central: &Path,
    skill: &SkillRecord,
    codex: Option<&Path>,
    manual: bool,
) -> Result<(String, Option<String>)> {
    let name = &skill.name;
    ensure!(skill.enabled && valid_name(name), "Unavailable Skill");
    let dir = central.join(name);
    ensure!(
        Path::new(&skill.central_path) == dir,
        "Unverified central path"
    );
    plain(central, true)?;
    plain(&dir, true)?;
    let file = dir.join("SKILL.md");
    plain(&file, false)?;
    ensure!(fs::metadata(&file)?.len() <= 1024 * 1024, "Oversized Skill");
    let raw = fs::read_to_string(&file)?;
    let digest = hash(&raw);
    ensure!(baseline == Some(&digest), "Pending peer confirmation");
    let (declared, desc) = parse_skill_md(&file).context("Invalid Skill")?;
    ensure!(
        declared == *name && hash(fs::read(&file)?) == digest,
        "Skill identity changed"
    );
    let desc = desc
        .context("Missing description")?
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    ensure!(
        !desc.is_empty() && desc.chars().count() <= 1024,
        "Invalid description"
    );
    let version = version_from_frontmatter(&raw);
    let source = if let Some(path) = codex {
        plain(path.parent().context("Missing root")?, true)?;
        plain(path, true)?;
        let src = path.join("SKILL.md");
        plain(&src, false)?;
        ensure!(hash(fs::read(src)?) == digest, "Pending Codex sync");
        format!("~/.codex/skills/{name}/SKILL.md")
    } else {
        file.to_str().context("Invalid source")?.replace('\\', "/")
    };
    let v = version.as_deref().unwrap_or("1.0.0");
    let encoded = serde_json::to_string(&desc)?;
    let title = if manual {
        "Skills Hub"
    } else {
        "Skills Hub · Orca"
    };
    let text=format!("---\nname: hub-{name}\ndescription: {encoded}\nmetadata:\n  version: \"{v}\"\n---\n\n\
        {title}\n\n用宿主允许的只读工具读取 `{source}` 并核对 name 为 `{name}`。以原文件所在目录解析脚本和参考资料，按最新原文执行。原件不可用、身份不符或权限不足时停止并说明缺口。保留当前 Bot 的引擎、工作区和审批范围，不借用其他宿主的凭据或权限。\n");
    Ok((text, version))
}

fn central_path(store: &SkillStore) -> Result<PathBuf> {
    Ok(store
        .get_setting("central_repo_path")?
        .filter(|p| !p.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(central_repo::app_install_skills_dir))
}

fn source(
    skill: SkillRecord,
    central: &Path,
    baseline: Option<&String>,
    codex: Option<&Path>,
    manual: bool,
) -> Source {
    let (entry, version) = match descriptor(baseline, central, &skill, codex, false) {
        Ok((text, v)) => (Some(text), v),
        Err(_) => (None, None),
    };
    let folder_entry = if manual {
        descriptor(baseline, central, &skill, None, true)
            .ok()
            .map(|v| v.0)
    } else {
        None
    };
    Source {
        folder_ready: folder_entry.is_some(),
        folder_entry,
        enabled: skill.enabled,
        id: skill.id,
        name: skill.name,
        codex: codex.is_some(),
        ready: entry.is_some(),
        entry,
        version,
    }
}

fn catalog(store: &SkillStore, home: &Path, manual: bool) -> Result<Vec<Source>> {
    let central = central_path(store)?;
    let codex: Set<_> = store
        .list_skill_targets_by_tool("codex")?
        .into_iter()
        .filter(|t| t.scope == "global" && t.instance.is_empty())
        .map(|t| (t.skill_id, PathBuf::from(t.target_path)))
        .collect();
    let hashes = store.orca_source_hashes()?;
    let mut list = vec![];
    for s in store.list_skills()? {
        let path = home.join(".codex/skills").join(&s.name);
        let linked = codex.contains(&(s.id.clone(), path.clone()));
        let baseline = hashes.get(&s.id);
        list.push(source(
            s,
            &central,
            baseline,
            linked.then_some(path.as_path()),
            manual,
        ));
    }
    list.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(list)
}

fn current(path: &Path) -> Result<Option<String>> {
    if !safe_fs::path_entry_exists(path)? {
        return Ok(None);
    }
    plain(path, true)?;
    let md = path.join("SKILL.md");
    plain(&md, false)?;
    ensure!(
        fs::read_dir(path)?.count() == 1 && fs::metadata(&md)?.len() <= 65536,
        "Unexpected Bot content"
    );
    Ok(Some(hash(fs::read(md)?)))
}

fn check_bot(bot: &Bot) -> Result<()> {
    match &bot.source {
        SourceKind::Native(verify) => verify(bot),
        SourceKind::Directory(folder) => folder.check(),
    }
}

// Only a folder with a matching private DB receipt and exactly one unchanged file is replaceable.
fn reconcile_entry(
    bot: &Bot,
    alias: &str,
    expected: Option<&String>,
    receipt: &mut Option<String>,
    apply: bool,
) -> Result<&'static str> {
    ensure!(
        alias.strip_prefix("hub-").is_some_and(valid_name),
        "Unsafe alias"
    );
    let dest = bot.root.join(alias);
    check_bot(bot)?;
    let Ok(old) = current(&dest) else {
        return Ok("conflict");
    };
    if old.is_some() && old != *receipt {
        return Ok("conflict");
    }
    let next = expected.map(hash);
    if old == next {
        if apply {
            *receipt = next;
        }
        return Ok(if old.is_some() { "synced" } else { "off" });
    }
    if !apply {
        return Ok("pending");
    }
    if let Some(text) = expected {
        if !safe_fs::path_entry_exists(&bot.root)? {
            fs::create_dir(&bot.root)?;
        }
        plain(&bot.root, true)?;
        let stage = tempfile::Builder::new()
            .prefix(".skills-hub-orca-")
            .tempdir_in(&bot.root)?;
        fs::write(stage.path().join("SKILL.md"), text)?;
        check_bot(bot)?;
        ensure!(
            current(&dest)? == old && current(stage.path())? == next,
            "Entry changed"
        );
        if old.is_some() {
            safe_fs::replace_skill_with_staged(&bot.root, &dest, stage.path())?;
        } else {
            safe_fs::publish_staged_skill_no_replace(&bot.root, stage.path(), &dest)?;
        }
        let _ = stage.keep();
    } else {
        check_bot(bot)?;
        ensure!(current(&dest)? == old, "Entry changed");
        safe_fs::move_skill_to_trash(&bot.root, &dest)?;
    }
    ensure!(current(&dest)? == next, "Bot verification failed");
    *receipt = next;
    Ok(if expected.is_some() { "synced" } else { "off" })
}

fn sync_bot(
    bot: &mut Bot,
    skills: &[Source],
    policy: &mut Policy,
    apply: bool,
    held_aliases: Option<&Set<String>>,
) {
    let owned = policy.owned.entry(bot.key.clone()).or_default();
    // A held skill is still assigned. Its existing reference must not be
    // mistaken for a stale alias and withdrawn during startup.
    // Only a full catalog proves an alias is stale.
    let mut stale: Set<_> = held_aliases.map_or_else(Set::new, |held| {
        owned
            .keys()
            .filter(|alias| !held.contains(*alias))
            .cloned()
            .collect()
    });
    for s in skills {
        let alias = format!("hub-{}", s.name);
        stale.remove(&alias);
        let want = bot.rules.wants(&s.id, &policy.shared);
        if !want && !owned.contains_key(&alias) {
            continue;
        }
        let mut receipt = owned.get(&alias).cloned();
        let ready = if bot.manual { s.folder_ready } else { s.ready };
        let state = if want && s.enabled && !ready {
            "unavailable"
        } else {
            let expected = match (&bot.source, want) {
                (_, false) => None,
                (SourceKind::Directory(_), true) => s.folder_entry.as_ref(),
                (_, true) => s.entry.as_ref(),
            };
            reconcile_entry(bot, &alias, expected, &mut receipt, apply).unwrap_or_else(|e| {
                log::warn!("[bots] sync {} {alias}: {e}", bot.folder);
                "error"
            })
        };
        if state == "off" && apply {
            bot.local.remove(&alias);
        }
        if let Some(value) = receipt {
            owned.insert(alias.clone(), value);
            if state != "conflict" {
                bot.local.remove(&alias);
            }
        } else {
            owned.remove(&alias);
        }
        if state != "off" {
            bot.states.insert(s.id.clone(), state);
        }
    }
    for alias in stale {
        let mut receipt = owned.get(&alias).cloned();
        let state = reconcile_entry(bot, &alias, None, &mut receipt, apply).unwrap_or("error");
        if state == "off" {
            owned.remove(&alias);
            bot.local.remove(&alias);
        } else {
            bot.states.insert(alias, state);
        }
    }
    if owned.is_empty() {
        policy.owned.remove(&bot.key);
    }
}

fn run(store: &SkillStore, home: &Path, change: Option<Change>, apply: bool) -> Result<Overview> {
    run_filtered(store, home, change, apply, &Set::new())
}

fn run_filtered(
    store: &SkillStore,
    home: &Path,
    change: Option<Change>,
    apply: bool,
    deferred: &Set<String>,
) -> Result<Overview> {
    let _guard = lock()?;
    let sync = if apply {
        Some(super::peer_sync::try_lock_peer_sync(store)?)
    } else {
        None
    };
    let raw = store.get_setting(KEY)?;
    let mut policy: Policy = serde_json::from_str(raw.as_deref().unwrap_or("{}"))?;
    let (mut bots, skipped) = discover(store, home, &policy, None)?;
    let skills = catalog(store, home, true)?;
    let mut changed = false;
    if let Some(change) = change {
        ensure!(apply, "Read-only Bot scan");
        let valid = |ids: &Set<String>| ids.iter().all(|id| skills.iter().any(|s| &s.id == id));
        match change {
            Change::Shared { revision, skills } => {
                ensure!(revision == policy.revision && valid(&skills), "ORCA_STALE");
                policy.shared = skills;
            }
            Change::Defaults {
                revision,
                provider,
                follow,
            } => {
                ensure!(
                    revision == policy.revision && bots.iter().any(|b| b.provider == provider),
                    "ORCA_STALE"
                );
                if follow {
                    ensure!(skipped == 0, "ORCA_STALE");
                    policy.defaults.insert(
                        provider.clone(),
                        bots.iter()
                            .filter(|b| b.provider == provider)
                            .map(|b| b.root.clone())
                            .collect(),
                    );
                } else {
                    policy.defaults.remove(&provider);
                }
            }
            Change::Bot {
                native,
                revision,
                key,
                rules,
            } => {
                let bot = bots
                    .iter_mut()
                    .find(|b| b.key == key)
                    .context("ORCA_STALE")?;
                ensure!(
                    revision == policy.revision
                        && valid(&rules.include)
                        && valid(&rules.exclude)
                        && rules.include.is_disjoint(&rules.exclude),
                    "ORCA_STALE"
                );
                // Keep a 2.4 assignment on references until the user has withdrawn them.
                if native && !policy.owned.contains_key(&key) {
                    policy.native.insert(key.clone());
                }
                bot.rules = rules.clone();
                policy.bots.insert(key, rules);
            }
        }
        changed = true;
    }
    if apply {
        for bot in &mut bots {
            if let Some((stable, previous)) = &bot.legacy {
                if !policy.legacy_engines.contains_key(stable) {
                    check_bot(bot)?;
                    policy
                        .legacy_engines
                        .insert(stable.clone(), previous.clone());
                    changed = true;
                }
            }
            if let Some(seen) = policy.defaults.get_mut(&bot.provider) {
                if seen.insert(bot.root.clone()) {
                    changed = true;
                    if !policy.bots.contains_key(&bot.key) && !policy.owned.contains_key(&bot.key) {
                        bot.rules.follow = true;
                        policy.bots.insert(bot.key.clone(), bot.rules.clone());
                        policy.native.insert(bot.key.clone());
                    }
                }
            }
        }
    }
    if changed {
        policy.revision += 1;
        // Commit intent first. An interrupted or locked destination will be retried on audit.
        store.set_setting_if_current(KEY, raw.as_deref(), &serde_json::to_string(&policy)?)?;
    }
    let targets = store.list_skill_targets_by_tool(TOOL)?;
    let mut held_aliases = Set::new();
    let mut active_skills = skills;
    active_skills.retain(|s| {
        if deferred.contains(&s.id) {
            held_aliases.insert(format!("hub-{}", s.name));
            false
        } else {
            true
        }
    });
    sync_assignments(
        store,
        &mut policy,
        &mut bots,
        &active_skills,
        &targets,
        sync.as_ref(),
        Some(&held_aliases),
    )?;
    let offline = policy
        .bots
        .keys()
        .filter(|k| !bots.iter().any(|b| &b.key == *k))
        .count();
    Ok(Overview {
        revision: policy.revision,
        shared: policy.shared,
        defaults: policy.defaults.into_keys().collect(),
        skills: active_skills,
        bots,
        skipped,
        offline,
    })
}

fn sync_assignments(
    store: &SkillStore,
    policy: &mut Policy,
    bots: &mut [Bot],
    skills: &[Source],
    targets: &[super::skill_store::SkillTargetRecord],
    guard: Option<&super::peer_sync::PeerSyncGuard>,
    held_aliases: Option<&Set<String>>,
) -> Result<()> {
    let before = policy.owned.clone();
    for bot in bots {
        bot.native = policy.native.contains(&bot.key)
            || (!policy.bots.contains_key(&bot.key) && !policy.owned.contains_key(&bot.key));
        if bot.native {
            native::sync(store, bot, skills, policy, targets, guard);
        } else {
            sync_bot(bot, skills, policy, guard.is_some(), held_aliases);
        }
    }
    if guard.is_some() && before != policy.owned {
        store.set_setting(KEY, &serde_json::to_string(policy)?)?;
    }
    Ok(())
}

pub fn overview(store: &SkillStore, change: Option<Change>, apply: bool) -> Result<Overview> {
    run(
        store,
        &dirs::home_dir().context("Home unavailable")?,
        change,
        apply,
    )
}

pub fn auto_sync(store: &SkillStore) -> Result<()> {
    auto_sync_report(store, &Set::new()).map(|_| ())
}

#[derive(Clone, Debug, Default)]
pub(crate) struct AutoSyncReport {
    pub failed: Set<String>,
    pub unavailable: Set<String>,
    pub conflicts: Set<String>,
    pub pending: Set<String>,
    pub offline: usize,
    pub skipped: usize,
    pub check_failed: bool,
}

impl AutoSyncReport {
    fn from_overview(view: &Overview) -> Self {
        let mut result = Self {
            offline: view.offline,
            skipped: view.skipped,
            ..Self::default()
        };
        let known: Set<_> = view.skills.iter().map(|s| &s.id).collect();
        for (id, status) in view.bots.iter().flat_map(|bot| &bot.states) {
            if matches!(*status, "synced" | "off") {
                continue;
            }
            // Stale legacy aliases have no corresponding skill ID. Never count
            // them as another skill or silently declare a clean Bot check.
            if !known.contains(id) {
                result.check_failed = true;
                continue;
            }
            match *status {
                "error" => {
                    result.failed.insert(id.clone());
                }
                "unavailable" => {
                    result.unavailable.insert(id.clone());
                }
                "conflict" => {
                    result.conflicts.insert(id.clone());
                }
                "pending" => {
                    result.pending.insert(id.clone());
                }
                _ => result.check_failed = true,
            }
        }
        result
    }
}

pub(crate) fn auto_sync_report(
    store: &SkillStore,
    deferred: &Set<String>,
) -> Result<AutoSyncReport> {
    if store.get_setting(KEY)?.is_none() {
        return Ok(AutoSyncReport::default());
    }
    let home = dirs::home_dir().context("Home unavailable")?;
    let view = run_filtered(store, &home, None, true, deferred)?;
    Ok(AutoSyncReport::from_overview(&view))
}

/// An ordinary file event only affects existing assignments. Full audits
/// handle new Bot defaults, legacy binding upgrades and stale alias cleanup.
pub(crate) fn auto_sync_report_for_skills(
    store: &SkillStore,
    deferred: &Set<String>,
    dirty: &Set<String>,
    previous: &AutoSyncReport,
) -> Result<AutoSyncReport> {
    if store.get_setting(KEY)?.is_none() {
        return Ok(AutoSyncReport::default());
    }
    let home = dirs::home_dir().context("Home unavailable")?;
    report_for_skills(store, &home, deferred, dirty, previous)
}

fn report_for_skills(
    store: &SkillStore,
    home: &Path,
    deferred: &Set<String>,
    dirty: &Set<String>,
    previous: &AutoSyncReport,
) -> Result<AutoSyncReport> {
    if previous.check_failed {
        let view = run_filtered(store, home, None, true, deferred)?;
        return Ok(AutoSyncReport::from_overview(&view));
    }
    let _guard = lock()?;
    let guard = super::peer_sync::try_lock_peer_sync(store)?;
    let Some(raw) = store.get_setting(KEY)? else {
        return Ok(AutoSyncReport::default());
    };
    let mut policy: Policy = serde_json::from_str(&raw)?;
    let mut report = previous.clone();
    let mut keys = Set::new();
    let mut skills = Vec::new();
    let mut targets = Vec::new();
    let central = central_path(store)?;
    for id in dirty.difference(deferred) {
        let Some(skill) = store.get_skill_by_id(id)? else {
            continue;
        };
        let alias = format!("hub-{}", skill.name);
        let mut affected = Set::new();
        for (key, rules) in &policy.bots {
            if rules.wants(id, &policy.shared) {
                affected.insert(key.clone());
            }
        }
        for (key, owned) in &policy.owned {
            if owned.contains_key(&alias) {
                affected.insert(key.clone());
            }
        }
        let mut codex = None;
        let path = home.join(".codex/skills").join(&skill.name);
        for target in store.list_skill_targets(id)? {
            if target.tool == TOOL {
                affected.insert(target.instance.clone());
                targets.push(target);
            } else if target.tool == "codex"
                && target.scope == "global"
                && target.instance.is_empty()
                && Path::new(&target.target_path) == path
            {
                codex = Some(path.as_path());
            }
        }
        if affected.is_empty() {
            continue;
        }
        keys.extend(affected);
        let baseline = store.orca_source_hash(id)?;
        skills.push(source(skill, &central, baseline.as_ref(), codex, true));
    }
    if keys.is_empty() {
        return Ok(report);
    }
    let (mut bots, skipped) = discover(store, home, &policy, Some(&keys))?;
    let offline = keys
        .iter()
        .filter(|key| !bots.iter().any(|bot| &bot.key == *key))
        .count();
    sync_assignments(
        store,
        &mut policy,
        &mut bots,
        &skills,
        &targets,
        Some(&guard),
        None,
    )?;
    let view = Overview {
        revision: policy.revision,
        shared: policy.shared,
        defaults: Vec::new(),
        skills,
        bots,
        skipped,
        offline,
    };
    let current = AutoSyncReport::from_overview(&view);
    // An incomplete check cannot prove a previous issue resolved.
    if offline == 0 && skipped == 0 {
        for skill in &view.skills {
            report.failed.remove(&skill.id);
            report.unavailable.remove(&skill.id);
            report.conflicts.remove(&skill.id);
            report.pending.remove(&skill.id);
        }
    }
    report.failed.extend(current.failed);
    report.unavailable.extend(current.unavailable);
    report.conflicts.extend(current.conflicts);
    report.pending.extend(current.pending);
    report.offline = report.offline.max(offline);
    report.skipped = report.skipped.max(skipped);
    report.check_failed |= current.check_failed;
    Ok(report)
}

#[cfg(test)]
#[path = "tests/orca.rs"]
mod tests;

#[cfg(test)]
#[path = "tests/live_bot_sync.rs"]
mod live_tests;
