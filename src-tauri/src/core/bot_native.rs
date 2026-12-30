//! A Bot copy is a normal peer, bound to one verified identity. Never infer
//! ownership from a matching name, even if the files currently match.
use super::*;
use crate::core::{content_hash, peer_sync, skill_store::SkillTargetRecord, sync_engine};

pub const TOOL: &str = "bot_native";
pub(crate) const PRIVATE: &str = ".maintenance\nlocal\nlogs\nruntime\n.env\n.env.*\ncredentials.json\nsecrets.json\n*.pem\n*.key\n";

fn rules_ok(root: &Path) -> Result<()> {
    plain(&root.join(".skillignore"), false)?;
    let rules = content_hash::load_ignore_patterns(root);
    ensure!(
        PRIVATE.lines().all(|r| rules.iter().any(|v| v == r)),
        "Missing private rules"
    );
    Ok(())
}

// Revalidate on every peer scan, including after restart. A stale database
// row must not grant write access to a different Bot occupying the path.
pub fn verify_target(store: &SkillStore, t: &SkillTargetRecord) -> Result<()> {
    let policy: Policy =
        serde_json::from_str(&store.get_setting(KEY)?.context("Missing Bot policy")?)?;
    ensure!(
        t.tool == TOOL
            && t.scope == "global"
            && policy.native.contains(&t.instance)
            && policy
                .bots
                .get(&t.instance)
                .is_some_and(|r| r.wants(&t.skill_id, &policy.shared)),
        "Bot not assigned"
    );
    let skill = store
        .get_skill_by_id(&t.skill_id)?
        .context("Missing Skill")?;
    let path = Path::new(&t.target_path);
    let root = path.parent().context("Invalid Bot root")?;
    ensure!(
        skill.enabled && valid_name(&skill.name) && path == root.join(&skill.name),
        "Invalid Bot skill"
    );
    if let Some(f) = managed_folders::load(store)?
        .into_iter()
        .find(|f| f.key == t.instance && f.kind == Kind::Bot)
    {
        ensure!(f.root == root, "Folder changed");
        f.check()?;
    } else if orca::verify_root(root, &t.instance, &policy)? {
        ensure!(
            (skill.source_ref.as_deref().map(Path::new) == Some(path)
                && store
                    .get_setting(&format!("local_adopted:{}", skill.id))?
                    .as_deref()
                    == Some(t.id.as_str()))
                || store
                    .get_setting(&format!("local_linked:{}", t.id))?
                    .as_deref()
                    == Some(t.target_path.as_str()),
            "Unbound Bot directory"
        );
    }
    plain(path, true)?;
    plain(&path.join("SKILL.md"), false)?;
    rules_ok(path)?;
    let (name, _) = parse_skill_md(&path.join("SKILL.md")).context("Invalid Bot Skill")?;
    ensure!(name == skill.name, "Changed Bot Skill identity");
    Ok(())
}

fn same_baseline(store: &SkillStore, id: &str, dir: &Path) -> Result<bool> {
    let baseline = filtered_baseline(store, id, dir)?;
    Ok(baseline.contains_key("SKILL.md")
        && baseline.len() <= peer_sync::MAX_FILES_PER_SKILL
        && peer_sync::checked_snapshot(dir)? == baseline)
}

type Snapshot = Map<String, (String, i64)>;

pub(super) fn filtered_baseline(store: &SkillStore, id: &str, dir: &Path) -> Result<Snapshot> {
    let rules = content_hash::load_ignore_patterns(dir);
    let mut baseline = Map::new();
    for (rel, hash, size) in store.get_skill_baseline(id)? {
        let name = rel.rsplit('/').next().unwrap_or(&rel);
        if !content_hash::is_rel_ignored(&rel, name, &rules) {
            baseline.insert(rel, (hash, size));
        }
    }
    Ok(baseline)
}

fn install(
    guard: &peer_sync::PeerSyncGuard,
    store: &SkillStore,
    bot: &Bot,
    skill: &SkillRecord,
    path: &Path,
    previous: Option<&SkillTargetRecord>,
) -> Result<()> {
    let src = Path::new(&skill.central_path);
    plain(src, true)?;
    plain(&src.join("SKILL.md"), false)?;
    let rules = src.join(".skillignore");
    if safe_fs::path_entry_exists(&rules)? {
        plain(&rules, false)?;
    }
    ensure!(same_baseline(store, &skill.id, src)?, "Unconfirmed source");
    ensure!(!safe_fs::path_entry_exists(path)?, "Local conflict");
    // Persist per-skill exclusions so CLI, GUI and every destination use
    // the same public file set, including when the Bot is the editor.
    sync_engine::merge_ignore_rules(guard, PRIVATE, src)?;
    rules_ok(src)?;
    peer_sync::push_ignore_rules_to_targets(guard, store, skill)?;
    let snap = peer_sync::checked_snapshot(src)?;
    ensure!(same_baseline(store, &skill.id, src)?, "Source changed");
    if !safe_fs::path_entry_exists(&bot.root)? {
        fs::create_dir(&bot.root)?;
    }
    check_bot(bot)?;
    let stage = tempfile::Builder::new()
        .prefix(".skills-hub-bot-")
        .tempdir_in(&bot.root)?;
    sync_engine::copy_dir_recursive(src, stage.path())?;
    sync_engine::carry_over_skillignore(guard, src, stage.path())?;
    rules_ok(stage.path())?;
    check_bot(bot)?;
    ensure!(
        peer_sync::checked_snapshot(stage.path())? == snap
            && peer_sync::checked_snapshot(src)? == snap,
        "Source changed"
    );
    safe_fs::publish_staged_skill_no_replace(&bot.root, stage.path(), path)?;
    let _ = stage.keep();
    ensure!(
        peer_sync::checked_snapshot(path)? == snap,
        "Bot copy changed"
    );
    if !previous.is_some_and(|t| t.status == "ok") {
        let row = SkillTargetRecord {
            id: uuid::Uuid::new_v4().to_string(),
            skill_id: skill.id.clone(),
            tool: TOOL.into(),
            scope: "global".into(),
            project_path: None,
            target_path: path.to_string_lossy().into_owned(),
            mode: "copy".into(),
            status: "ok".into(),
            last_error: None,
            synced_at: None,
            instance: bot.key.clone(),
        };
        if let Err(err) = store.upsert_skill_target(&row) {
            if peer_sync::checked_snapshot(path)? == snap {
                safe_fs::move_skill_to_trash(&bot.root, path)?;
            }
            return Err(err);
        }
    }
    Ok(())
}

pub(crate) fn removable(
    store: &SkillStore,
    skill: &SkillRecord,
    path: &Path,
) -> Result<Map<String, (String, i64)>> {
    plain(path, true)?;
    rules_ok(path)?;
    ensure!(same_baseline(store, &skill.id, path)?, "Edited copy");
    ensure!(
        skill.source_ref.as_deref().map(Path::new) != Some(path),
        "Original"
    );
    let snap = peer_sync::checked_snapshot(path)?;
    // Never recycle private files, untracked files or redirected entries.
    for entry in walkdir::WalkDir::new(path) {
        let item = entry?;
        let rel = item
            .path()
            .strip_prefix(path)?
            .to_string_lossy()
            .replace('\\', "/");
        plain(item.path(), item.file_type().is_dir())?;
        ensure!(
            item.file_type().is_dir() || rel == ".skillignore" || snap.contains_key(&rel),
            "Local files"
        );
    }
    Ok(snap)
}

fn withdraw(
    _guard: &peer_sync::PeerSyncGuard,
    store: &SkillStore,
    bot: &Bot,
    skill: &SkillRecord,
    path: &Path,
) -> Result<()> {
    let trash = if safe_fs::path_entry_exists(path)? {
        let snap = removable(store, skill, path)?;
        check_bot(bot)?;
        ensure!(
            peer_sync::checked_snapshot(path)? == snap,
            "Changed before removal"
        );
        safe_fs::move_skill_to_trash(&bot.root, path)?
    } else {
        None
    };
    if let Err(e) = store.delete_skill_target_instance(&skill.id, TOOL, "global", None, &bot.key) {
        if let Some(receipt) = trash {
            safe_fs::restore_skill_from_trash_no_displace(&bot.root, path, &receipt)?;
        }
        return Err(e);
    }
    Ok(())
}

fn state(
    store: &SkillStore,
    bot: &Bot,
    s: &Source,
    target: Option<&SkillTargetRecord>,
    want: bool,
    guard: Option<&peer_sync::PeerSyncGuard>,
) -> Result<&'static str> {
    check_bot(bot)?;
    ensure!(valid_name(&s.name), "Invalid name");
    let mut path = bot.root.join(&s.name);
    let skill = store.get_skill_by_id(&s.id)?.context("Missing Skill")?;
    ensure!(skill.name == s.name, "Skill changed");
    if !skill.enabled && target.is_some_and(|t| t.status == "disabled") && want {
        return Ok("off");
    }
    if let Some(t) = target {
        let bound = Path::new(&t.target_path);
        if bound != path {
            // An explicitly adopted provider-specific copy must stay there.
            // Never recreate it under the default Bot root if it disappears.
            ensure!(!bot.manual, "Target moved");
            verify_target(store, t)?;
            path = bound.to_owned();
        }
    }
    if !want || !skill.enabled {
        if target.is_none() {
            return Ok("off");
        }
        let Some(guard) = guard else {
            return Ok("pending");
        };
        withdraw(guard, store, bot, &skill, &path)?;
        return Ok("off");
    }
    if safe_fs::path_entry_exists(&path)? {
        ensure!(
            !target.is_some_and(|t| t.status == "disabled"),
            "Unexpected active directory"
        );
        let t = target.context("Local conflict")?;
        verify_target(store, t)?;
        if same_baseline(store, &s.id, &path)? {
            return Ok("synced");
        }
        let here = peer_sync::checked_snapshot(&path)?;
        for p in peer_sync::scan_peers(store, &skill)? {
            if p.state == peer_sync::PeerState::Edited
                && peer_sync::checked_snapshot(Path::new(&p.path))? != here
            {
                return Ok("conflict");
            }
        }
        return Ok("pending");
    }
    if !s.folder_ready {
        return Ok("unavailable");
    }
    let Some(guard) = guard else {
        return Ok("pending");
    };
    install(guard, store, bot, &skill, &path, target)?;
    Ok("synced")
}

pub(super) fn sync(
    store: &SkillStore,
    bot: &mut Bot,
    skills: &[Source],
    policy: &Policy,
    targets: &[SkillTargetRecord],
    guard: Option<&peer_sync::PeerSyncGuard>,
) {
    for s in skills {
        let want = bot.rules.wants(&s.id, &policy.shared);
        let target = targets
            .iter()
            .find(|t| t.instance == bot.key && t.skill_id == s.id);
        if !want && target.is_none() {
            continue;
        }
        let status = state(store, bot, s, target, want, guard).unwrap_or_else(|e| {
            log::warn!("[bots] {} {}: {e}", bot.folder, s.name);
            "conflict"
        });
        if status != "off" {
            bot.states.insert(s.id.clone(), status);
        }
        if let Some(t) = target.filter(|_| status != "conflict") {
            bot.local
                .retain(|_, path| path.as_path() != Path::new(&t.target_path));
        }
    }
}
