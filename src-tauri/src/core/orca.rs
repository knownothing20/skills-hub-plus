//! Orca entries are small launch instructions, never peers in bidirectional sync.
//! Only write inside the real Bot skills folder, never its junctions or ACP caches.
use super::{
    central_repo,
    installer::parse_skill_md,
    safe_fs,
    skill_metadata::version_from_frontmatter,
    skill_store::{SkillRecord, SkillStore},
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap as Map, BTreeSet as Set},
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
};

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
}

#[derive(Deserialize)]
#[serde(tag = "scope", rename_all = "lowercase")]
pub enum Change {
    Shared {
        revision: u64,
        skills: Set<String>,
    },
    Bot {
        revision: u64,
        key: String,
        rules: Rules,
    },
}

#[derive(Deserialize)]
struct Identity {
    id: String,
    name: String,
    agent: String,
}

#[derive(Serialize)]
pub struct Bot {
    key: String,
    name: String,
    folder: String,
    engine: String,
    rules: Rules,
    local: Map<String, PathBuf>,
    states: Map<String, &'static str>,
    #[serde(skip)]
    root: PathBuf,
}

#[derive(Serialize)]
struct Source {
    id: String,
    name: String,
    version: Option<String>,
    codex: bool,
    ready: bool,
    #[serde(skip)]
    enabled: bool,
    #[serde(skip)]
    entry: Option<String>,
}

#[derive(Serialize)]
pub struct Overview {
    revision: u64,
    shared: Set<String>,
    skills: Vec<Source>,
    bots: Vec<Bot>,
    skipped: usize,
    offline: usize,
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

fn identify(dir: &Path) -> Result<Identity> {
    let base = dir.parent().context("Missing bots root")?;
    plain(base.parent().context("Missing Orca root")?, true)?;
    plain(base, true)?;
    plain(dir, true)?;
    let cfg = dir.join("bot.json");
    plain(&cfg, false)?;
    ensure!(
        fs::metadata(&cfg)?.len() <= 1024 * 1024,
        "Oversized Bot configuration"
    );
    let raw = fs::read_to_string(cfg)?;
    let identity: Identity = serde_json::from_str(raw.trim_start_matches('\u{feff}'))?;
    ensure!(
        !identity.id.trim().is_empty() && !identity.agent.trim().is_empty(),
        "Missing Bot identity"
    );
    Ok(identity)
}

fn bot_key(id: &Identity, folder: &str) -> String {
    // A recreated Bot, moved directory or a different engine must not inherit a previous grant.
    hash(format!("{}\0{}\0{}", id.id, folder, id.agent))
}

fn inspect_bot(dir: PathBuf, folder: String, policy: &Policy) -> Result<(String, Bot)> {
    let identity = identify(&dir)?;
    let key = bot_key(&identity, &folder);
    let root = dir.join("skills");
    let mut local = Map::new();
    for parent in [
        &dir,
        &dir.join(".opencode"),
        &dir.join(".agents"),
        &dir.join(".claude"),
    ] {
        if !safe_fs::path_entry_exists(parent)? {
            continue;
        }
        plain(parent, true)?;
        let path = parent.join("skills");
        if !safe_fs::path_entry_exists(&path)? {
            continue;
        }
        if path != root && fs::canonicalize(&path)? == fs::canonicalize(&root)? {
            continue;
        }
        plain(&path, true)?;
        for child in fs::read_dir(&path)? {
            let child = child?;
            let name = child.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || plain(&child.path(), true).is_err() {
                continue;
            }
            if plain(&child.path().join("SKILL.md"), false).is_ok() {
                let label = if path == root {
                    name
                } else {
                    format!(
                        "{}/{}",
                        parent.file_name().unwrap_or_default().to_string_lossy(),
                        name
                    )
                };
                local.insert(label, child.path());
            }
        }
    }
    Ok((
        identity.id,
        Bot {
            rules: policy.bots.get(&key).cloned().unwrap_or_default(),
            key,
            name: identity.name,
            folder,
            engine: identity.agent,
            root,
            local,
            states: Map::new(),
        },
    ))
}

fn discover(home: &Path, policy: &Policy) -> Result<(Vec<Bot>, usize)> {
    let parent = home.join(".orca");
    let base = parent.join("bots");
    if !safe_fs::path_entry_exists(&parent)? {
        return Ok((vec![], 0));
    }
    plain(&parent, true)?;
    if !safe_fs::path_entry_exists(&base)? {
        return Ok((vec![], 0));
    }
    plain(&base, true)?;
    let mut found = vec![];
    let mut counts = Map::new();
    let mut skipped = 0;
    for item in fs::read_dir(base)? {
        let item = item?;
        let folder = item.file_name().to_string_lossy().into_owned();
        if folder != "bot"
            && !folder
                .strip_prefix("bot-")
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()))
        {
            continue;
        }
        match inspect_bot(item.path(), folder, policy) {
            Ok((id, bot)) => {
                *counts.entry(id.clone()).or_insert(0usize) += 1;
                found.push((id, bot));
            }
            Err(err) => {
                skipped += 1;
                log::warn!("[orca] Bot skipped: {err}");
            }
        }
    }
    let mut bots = vec![];
    for (id, bot) in found {
        if counts[&id] == 1 {
            bots.push(bot)
        } else {
            skipped += 1;
        }
    }
    bots.sort_by_key(|b| {
        b.folder
            .trim_start_matches("bot-")
            .parse::<u64>()
            .unwrap_or(0)
    });
    Ok((bots, skipped))
}

fn descriptor(
    baseline: Option<&String>,
    central: &Path,
    skill: &SkillRecord,
    codex: Option<&Path>,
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
    let text=format!("---\nname: hub-{name}\ndescription: {encoded}\nmetadata:\n  version: \"{v}\"\n---\n\n\
        Skills Hub · Orca\n\n用宿主允许的只读工具读取 `{source}` 并核对 name 为 `{name}`。以原文件所在目录解析脚本和参考资料，按最新原文执行。原件不可用、身份不符或权限不足时停止并说明缺口。保留当前 Bot 的引擎、工作区和审批范围，不借用其他宿主的凭据或权限。\n");
    Ok((text, version))
}

fn catalog(store: &SkillStore, home: &Path) -> Result<Vec<Source>> {
    let central = store
        .get_setting("central_repo_path")?
        .filter(|p| !p.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(central_repo::app_install_skills_dir);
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
        let (entry, version) = match descriptor(
            hashes.get(&s.id),
            &central,
            &s,
            linked.then_some(path.as_path()),
        ) {
            Ok((text, v)) => (Some(text), v),
            Err(_) => (None, None),
        };
        list.push(Source {
            enabled: s.enabled,
            id: s.id,
            name: s.name,
            codex: linked,
            ready: entry.is_some(),
            entry,
            version,
        });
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
    let dir = bot.root.parent().context("Missing Bot")?;
    ensure!(
        bot_key(&identify(dir)?, &bot.folder) == bot.key,
        "Bot changed"
    );
    if safe_fs::path_entry_exists(&bot.root)? {
        plain(&bot.root, true)?;
    }
    Ok(())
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
    ensure!(current(&dest)? == next, "Orca verification failed");
    *receipt = next;
    Ok(if expected.is_some() { "synced" } else { "off" })
}

fn sync_bot(bot: &mut Bot, skills: &[Source], policy: &mut Policy, apply: bool) {
    let owned = policy.owned.entry(bot.key.clone()).or_default();
    let mut stale: Set<_> = owned.keys().cloned().collect();
    for s in skills {
        let alias = format!("hub-{}", s.name);
        stale.remove(&alias);
        let want = bot.rules.wants(&s.id, &policy.shared);
        if !want && !owned.contains_key(&alias) {
            continue;
        }
        let mut receipt = owned.get(&alias).cloned();
        let state = if want && s.enabled && !s.ready {
            "unavailable"
        } else {
            let expected = if want { s.entry.as_ref() } else { None };
            reconcile_entry(bot, &alias, expected, &mut receipt, apply).unwrap_or_else(|e| {
                log::warn!("[orca] sync {} {alias}: {e}", bot.folder);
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
    let _guard = LOCK.lock().map_err(|_| anyhow::anyhow!("Orca busy"))?;
    let raw = store.get_setting(KEY)?;
    let mut policy: Policy = serde_json::from_str(raw.as_deref().unwrap_or("{}"))?;
    let (mut bots, skipped) = discover(home, &policy)?;
    let skills = catalog(store, home)?;
    if let Some(change) = change {
        let valid = |ids: &Set<String>| ids.iter().all(|id| skills.iter().any(|s| &s.id == id));
        match change {
            Change::Shared { revision, skills } => {
                ensure!(revision == policy.revision && valid(&skills), "ORCA_STALE");
                policy.shared = skills;
            }
            Change::Bot {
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
                bot.rules = rules.clone();
                policy.bots.insert(key, rules);
            }
        }
        policy.revision += 1;
        // Commit intent first. An interrupted or locked destination will be retried on audit.
        store.set_setting(KEY, &serde_json::to_string(&policy)?)?;
    }
    let before = policy.owned.clone();
    for bot in &mut bots {
        sync_bot(bot, &skills, &mut policy, apply);
    }
    if apply && before != policy.owned {
        store.set_setting(KEY, &serde_json::to_string(&policy)?)?;
    }
    let offline = policy
        .bots
        .keys()
        .filter(|k| !bots.iter().any(|b| &b.key == *k))
        .count();
    Ok(Overview {
        revision: policy.revision,
        shared: policy.shared,
        skills,
        bots,
        skipped,
        offline,
    })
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
    if store.get_setting(KEY)?.is_some() {
        overview(store, None, true)?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "tests/orca.rs"]
mod tests;
