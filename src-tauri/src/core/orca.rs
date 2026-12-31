//! Orca-specific discovery and identity verification.
use super::*;
#[derive(Deserialize)]
struct Identity {
    id: String,
    name: String,
    agent: String,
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
        !identity.id.trim().is_empty()
            && !identity.agent.trim().is_empty()
            && !identity.id.contains('\0')
            && !identity.agent.contains('\0'),
        "Missing Bot identity"
    );
    Ok(identity)
}

// Bot ID and folder name are the provider's identity. The model and engine
// are runtime choices; neither grants a new Bot access to an existing copy.
fn bot_key(id: &str, folder: &str) -> String {
    hash(format!("Orca\0{id}\0{folder}"))
}

fn old_key(id: &str, folder: &str, engine: &str) -> String {
    hash(format!("{id}\0{folder}\0{engine}"))
}

fn resolve_binding(
    id: &str,
    folder: &str,
    policy: &Policy,
    engines: &Set<String>,
) -> Result<(String, Option<String>)> {
    let stable = bot_key(id, folder);
    let known = |key: &String| {
        policy.bots.contains_key(key)
            || policy.owned.contains_key(key)
            || policy.native.contains(key)
    };
    let mut matches = engines
        .iter()
        .chain(policy.legacy_engines.get(&stable))
        .map(|engine| (old_key(id, folder, engine), engine.clone()))
        .filter(|(key, _)| known(key))
        .collect::<Map<_, _>>();
    if let Some((key, engine)) = matches.pop_first() {
        ensure!(
            matches.is_empty() && !known(&stable),
            "Ambiguous Bot assignments"
        );
        if let Some(bound) = policy.legacy_engines.get(&stable) {
            ensure!(*bound == engine, "Legacy binding changed");
        }
        return Ok((key, Some(engine)));
    }
    ensure!(
        !policy.legacy_engines.contains_key(&stable),
        "Missing legacy assignment"
    );
    Ok((stable, None))
}

// Only for reconstructing historical keys. New engines need no registration.
// Include other installed Bots' providers even when the old one is no longer active here.
fn legacy_candidates() -> Set<String> {
    [
        "codex",
        "opencode",
        "opencode2",
        "claude",
        "claude-code",
        "gemini",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}

// Only this directory belongs to the Bot. Neither agent nor model selects it.
pub(super) fn native_root(dir: &Path) -> PathBuf {
    dir.join("skills")
}

// Inventory and previously bound copies only. An engine may create, remove or
// redirect these during upgrades without changing the Bot's native identity.
const ENGINE_PARENTS: &[&str] = &[".opencode", ".agents", ".claude"];

// Assigned copies may still live under an engine folder from an earlier receipt.
pub(super) fn is_copy_path(bot: &Bot, name: &str, path: &Path) -> bool {
    let Some(dir) = bot.root.parent() else {
        return false;
    };
    std::iter::once("")
        .chain(ENGINE_PARENTS.iter().copied())
        .any(|part| dir.join(part).join("skills").join(name).as_os_str() == path.as_os_str())
}

pub(crate) fn watch_bot_roots(home: &Path) -> Vec<PathBuf> {
    let orca = home.join(".orca");
    let base = orca.join("bots");
    if plain(&orca, true).is_err() || plain(&base, true).is_err() {
        return Vec::new();
    }
    let mut paths = Vec::new();
    if let Ok(entries) = fs::read_dir(base) {
        for entry in entries.flatten() {
            let dir = entry.path();
            if !entry.file_name().to_str().is_some_and(bot_folder) || plain(&dir, true).is_err() {
                continue;
            }
            for part in std::iter::once("").chain(ENGINE_PARENTS.iter().copied()) {
                let parent = dir.join(part);
                let root = parent.join("skills");
                let safe = |p: &Path| {
                    matches!(safe_fs::path_entry_exists(p), Ok(false)) || plain(p, true).is_ok()
                };
                if safe(&parent) && safe(&root) {
                    paths.push(root);
                }
            }
        }
    }
    paths
}

fn inventory_dir(root: &Path, label: &str, local: &mut Map<String, PathBuf>) -> Result<()> {
    for child in fs::read_dir(root)? {
        let child = child?;
        let name = child.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || plain(&child.path(), true).is_err() {
            continue;
        }
        if plain(&child.path().join("SKILL.md"), false).is_ok() {
            local.insert(format!("{label}{name}"), child.path());
        }
    }
    Ok(())
}

fn inspect_bot(dir: PathBuf, folder: String, inventory: bool) -> Result<(String, Bot)> {
    let identity = identify(&dir)?;
    let key = bot_key(&identity.id, &folder);
    let root = native_root(&dir);
    let mut local = Map::new();
    if safe_fs::path_entry_exists(&root)? {
        plain(&root, true)?;
        if inventory {
            inventory_dir(&root, "", &mut local)?;
        }
    }
    if inventory {
        for part in ENGINE_PARENTS {
            let parent = dir.join(part);
            let path = parent.join("skills");
            // Never traverse an engine redirect or let an unreadable optional
            // directory hide the native assignment in bot-status.
            if plain(&parent, true).is_ok()
                && plain(&path, true).is_ok()
                && inventory_dir(&path, &format!("{part}/"), &mut local).is_err()
            {
                log::warn!("[orca] Optional engine inventory incomplete");
            }
        }
    }
    Ok((
        identity.id,
        Bot {
            native: false,
            provider: "Orca".into(),
            manual: false,
            source: SourceKind::Native(check_bot),
            rules: Rules::default(),
            legacy: None,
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

pub(crate) fn bot_folder(folder: &str) -> bool {
    folder == "bot"
        || folder
            .strip_prefix("bot-")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()))
}

pub(super) fn discover(
    home: &Path,
    policy: &Policy,
    keys: Option<&Set<String>>,
) -> Result<(Vec<Bot>, usize)> {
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
        if !bot_folder(&folder) {
            continue;
        }
        // Check every identity for clones and legacy engine bindings. Only
        // a full inventory needs to enumerate local Skill directories.
        match inspect_bot(item.path(), folder, keys.is_none()) {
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
    let mut engines = legacy_candidates();
    engines.extend(found.iter().map(|(_, bot)| bot.engine.clone()));
    for (id, mut bot) in found {
        if counts[&id] == 1 {
            let Ok((key, legacy)) = resolve_binding(&id, &bot.folder, policy, &engines) else {
                log::warn!("Conflicting assignments for {}", bot.folder);
                skipped += 1;
                continue;
            };
            if keys.is_some_and(|keys| !keys.contains(&key)) {
                continue;
            }
            bot.legacy = legacy.map(|engine| (bot.key.clone(), engine));
            bot.rules = policy.bots.get(&key).cloned().unwrap_or_default();
            bot.key = key;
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

fn check_bot(bot: &Bot) -> Result<()> {
    checked_identity(bot).map(|_| ())
}

pub(super) fn runtime_identity(bot: &Bot) -> Result<String> {
    let identity = checked_identity(bot)?;
    ensure!(identity.agent == bot.engine, "Bot engine changed");
    Ok(identity.id)
}

fn checked_identity(bot: &Bot) -> Result<Identity> {
    let dir = bot.root.parent().context("Missing Bot")?;
    ensure!(
        dir.file_name().and_then(|n| n.to_str()) == Some(bot.folder.as_str())
            && bot.root == native_root(dir),
        "Bot directory changed"
    );
    let current = identify(dir)?;
    let stable = bot_key(&current.id, &bot.folder);
    let valid = match &bot.legacy {
        Some((saved, engine)) => {
            *saved == stable && old_key(&current.id, &bot.folder, engine) == bot.key
        }
        None => stable == bot.key,
    };
    ensure!(valid, "Bot changed");
    if safe_fs::path_entry_exists(&bot.root)? {
        plain(&bot.root, true)?;
    }
    Ok(current)
}

/// Return true for an engine-specific root, which requires an adoption receipt.
pub(super) fn verify_root(root: &Path, key: &str, policy: &Policy) -> Result<bool> {
    let parent = root.parent().context("Bot folder missing")?;
    let dir = if parent
        .file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|s| ENGINE_PARENTS.contains(&s))
    {
        parent.parent().context("Bot folder missing")?
    } else {
        parent
    };
    let folder = dir
        .file_name()
        .and_then(|n| n.to_str())
        .context("Invalid folder")?;
    let home = dir.ancestors().nth(3).context("Invalid home")?;
    #[cfg(not(test))]
    ensure!(Some(home) == dirs::home_dir().as_deref(), "Unexpected home");
    ensure!(
        dir == home.join(".orca/bots").join(folder) && root == parent.join("skills"),
        "Unexpected Bot path"
    );
    let current = identify(dir)?;
    plain(parent, true)?;
    ensure!(bot_folder(folder), "Unexpected Bot folder");
    let mut engines = legacy_candidates();
    engines.insert(current.agent);
    // Peer sync runs independently of the UI scan. It must also reject a cloned ID.
    for entry in fs::read_dir(dir.parent().context("Missing Bot root")?)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == folder || !name.to_str().is_some_and(bot_folder) {
            continue;
        }
        if let Ok(other) = identify(&entry.path()) {
            ensure!(other.id != current.id, "Duplicate Bot identity");
            engines.insert(other.agent);
        }
    }
    let (expected, _) = resolve_binding(&current.id, folder, policy, &engines)?;
    ensure!(expected == key, "Bot identity changed");
    plain(root, true)?;
    Ok(parent != dir)
}
