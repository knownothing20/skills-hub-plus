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
            native: false,
            provider: "Orca".into(),
            manual: false,
            source: SourceKind::Native(check_bot),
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

pub(super) fn discover(home: &Path, policy: &Policy) -> Result<(Vec<Bot>, usize)> {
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

pub(super) fn verify_root(root: &Path, key: &str) -> Result<()> {
    let dir = root.parent().context("Bot folder missing")?;
    let folder = dir
        .file_name()
        .and_then(|n| n.to_str())
        .context("Invalid folder")?;
    let home = dir.ancestors().nth(3).context("Invalid home")?;
    #[cfg(not(test))]
    ensure!(Some(home) == dirs::home_dir().as_deref(), "Unexpected home");
    ensure!(
        root == home.join(".orca/bots").join(folder).join("skills")
            && bot_key(&identify(dir)?, folder) == key,
        "Bot identity changed"
    );
    plain(root, true)
}
