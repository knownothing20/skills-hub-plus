//! Read-only expectations for an Orca launch. Neither a permission grant nor
//! evidence that an engine actually opened the expected file.
use super::*;
use crate::commands::account_commands::safe_content;
use crate::core::skill_store::{SkillTargetRecord, SCHEMA_VERSION};
use rusqlite::{Connection, OpenFlags};
use std::io::Read;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeManifest {
    schema_version: u8,
    app: String,
    bot_key: String,
    bot_id: String,
    folder: String,
    engine: String,
    revision: String,
    skills: Vec<Entry>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    name: String,
    version: String,
    relative_path: String,
    sha256: String,
}

pub fn runtime_manifest(db: PathBuf, app: &str, key: &str) -> Result<RuntimeManifest> {
    let home = dirs::home_dir().context("Home unavailable")?;
    manifest_at(&db, &home, app, key)
}

fn plain_dir(path: &Path) -> Result<()> {
    ensure!(
        path.is_absolute()
            && !path
                .components()
                .any(|c| c == std::path::Component::ParentDir),
        "Unsafe directory"
    );
    for dir in path.ancestors() {
        plain(dir, true)?;
    }
    Ok(())
}

fn token(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 256
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-:".contains(&b))
}

pub(super) fn manifest_at(db: &Path, home: &Path, app: &str, key: &str) -> Result<RuntimeManifest> {
    ensure!(
        app == "Orca"
            && key.len() == 64
            && key
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "Invalid selector"
    );
    plain_dir(home)?;
    plain(db, false)?;
    // Share an existing writer lock, never create it during a read.
    let lock_path = db.with_file_name(crate::core::peer_sync::PEER_SYNC_LOCK_FILE);
    let reader = if safe_fs::path_entry_exists(&lock_path)? {
        plain(&lock_path, false)?;
        let file = fs::File::open(&lock_path)?;
        file.try_lock_shared()?;
        Some(file)
    } else {
        None
    };
    // Hub uses rollback journals. Even a read-only SQLite open may create
    // sidecars for a WAL database. Never use immutable=1 on a live database.
    let mut header = [0; 20];
    fs::File::open(db)?.read_exact(&mut header)?;
    ensure!(
        &header[..16] == b"SQLite format 3\0" && header[18..] == [1, 1],
        "Unsupported database"
    );
    // SkillStore opens a fresh connection per query. Detect concurrent commits
    // on the SAME observer connection, without creating the writer lock file.
    let observer = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let generation = || observer.query_row("PRAGMA data_version", [], |r| r.get::<_, i64>(0));
    let before = generation()?;
    ensure!(
        observer.query_row("PRAGMA user_version", [], |r| r.get::<_, i32>(0))? == SCHEMA_VERSION,
        "Unsupported schema"
    );
    let store = SkillStore::read_only(db.to_owned());
    let raw = store.get_setting(KEY)?.context("Missing policy")?;
    let policy: Policy = serde_json::from_str(&raw)?;
    let keys = Set::from([key.to_owned()]);
    let (bots, skipped) = discover(&store, home, &policy, Some(&keys))?;
    let [bot] = bots.as_slice() else {
        anyhow::bail!("Missing or ambiguous Bot");
    };
    ensure!(
        skipped == 0
            && bot.key == key
            && !bot.manual
            && bot.provider == app
            && bot.root == orca::native_root(&home.join(".orca/bots").join(&bot.folder))
            && policy.native.contains(key)
            && policy.bots.contains_key(key)
            && !policy.owned.contains_key(key)
            && policy.revision > 0,
        "Unverified native binding"
    );
    let bot_id = orca::runtime_identity(bot)?;
    ensure!(token(&bot_id) && token(&bot.engine), "Invalid identity");
    let skills = entries(&store, &policy, bot)?;
    ensure!(
        orca::runtime_identity(bot)? == bot_id && generation()? == before,
        "Snapshot changed"
    );
    ensure!(
        reader.is_some() || !safe_fs::path_entry_exists(&lock_path)?,
        "Sync started"
    );
    Ok(RuntimeManifest {
        schema_version: 1,
        app: app.to_owned(),
        bot_key: bot.key.clone(),
        bot_id,
        folder: bot.folder.clone(),
        engine: bot.engine.clone(),
        revision: policy.revision.to_string(),
        skills,
    })
}

fn entries(store: &SkillStore, policy: &Policy, bot: &Bot) -> Result<Vec<Entry>> {
    // Derive the expected set from intent, not the surviving targets. Never
    // silently return a partial list when a requested ID or directory vanished.
    let rules = &bot.rules;
    ensure!(rules.include.is_disjoint(&rules.exclude), "Ambiguous rules");
    let mut wanted: Set<_> = rules
        .include
        .union(&policy.shared)
        .filter(|id| rules.wants(id, &policy.shared))
        .collect();
    ensure!(!wanted.is_empty(), "No assignments");
    let central = central_path(store)?;
    plain_dir(&central)?;
    managed_folders::ensure_separate(&central, &bot.root)?;
    let catalog = store.list_skills()?;
    let targets = store.overview_targets()?;
    let mut result = Vec::new();
    for t in targets
        .iter()
        .filter(|t| t.tool == TOOL && t.instance == bot.key)
    {
        ensure!(
            wanted.remove(&t.skill_id),
            "Unexpected or duplicate binding"
        );
        let skill = catalog
            .iter()
            .find(|s| s.id == t.skill_id)
            .context("Missing Skill")?;
        ensure!(
            catalog
                .iter()
                .filter(|s| s.name.eq_ignore_ascii_case(&skill.name))
                .count()
                == 1,
            "Ambiguous Skill"
        );
        let dir = bot.root.join(&skill.name);
        ensure!(
            valid_name(&skill.name)
                && Path::new(&t.target_path) == dir
                && !targets.iter().any(|other| other.id != t.id
                    && safe_fs::lexical_paths_agree(Path::new(&other.target_path), &dir)),
            "Ambiguous target"
        );
        result.push(verified_entry(store, &central, skill, t)?);
    }
    ensure!(wanted.is_empty(), "Missing targets");
    result.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(result)
}

fn verified_entry(
    store: &SkillStore,
    central: &Path,
    skill: &SkillRecord,
    target: &SkillTargetRecord,
) -> Result<Entry> {
    ensure!(
        skill.status == "ok"
            && skill.enabled
            && target.status == "ok"
            && target.mode == "copy"
            && target.project_path.is_none()
            && target.last_error.is_none()
            && store
                .get_setting(&SkillStore::sync_progress_key(&skill.id))?
                .is_none_or(|v| v.is_empty())
            && store
                .get_setting(&format!("account_paused_v1:{}", target.id))?
                .is_none_or(|v| v.is_empty()),
        "Unavailable copy"
    );
    let name = &skill.name;
    let src = central.join(name);
    let dst = Path::new(&target.target_path);
    ensure!(
        Path::new(&skill.central_path) == src,
        "Unexpected central directory"
    );
    for entry in [src.join("SKILL.md"), dst.join("SKILL.md")] {
        plain(entry.parent().context("Missing directory")?, true)?;
        plain(&entry, false)?;
        ensure!(fs::metadata(entry)?.len() <= 1024 * 1024, "Oversized entry");
    }
    native::verify_target(store, target)?;
    // Distribution's strict reader additionally rejects redirected trees,
    // oversized public files and unexcluded private data.
    let public = safe_content(&src)?;
    ensure!(
        public == native::filtered_baseline(store, &skill.id, &src)?,
        "Pending source"
    );
    let digest = &public.get("SKILL.md").context("Missing entry")?.0;
    let (_, version) = descriptor(Some(digest), central, skill, None, false)?;
    ensure!(
        native::filtered_baseline(store, &skill.id, dst)? == public && safe_content(dst)? == public,
        "Unconfirmed Bot copy"
    );
    Ok(Entry {
        name: name.clone(),
        version: version.context("Missing version")?,
        relative_path: format!("skills/{name}/SKILL.md"),
        sha256: digest.clone(),
    })
}
