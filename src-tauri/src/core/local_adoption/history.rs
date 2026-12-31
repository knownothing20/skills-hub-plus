//! Opt-in adoption of a previous, fully identified baseline at its existing location.
use super::{automatic::Observation, *};
use crate::commands::sync_commands::EnablePathIdentity;
use crate::core::skill_metadata::version_from_frontmatter;
use sha2::{Digest, Sha256};

pub(crate) const UPGRADE_HISTORY: &str = "auto_upgrade_historical_copies_v1";

pub(crate) fn history_enabled(store: &SkillStore) -> Result<bool> {
    Ok(store.get_setting(UPGRADE_HISTORY)?.as_deref() == Some("true"))
}

fn release(bytes: &[u8]) -> Option<[u64; 3]> {
    let text = std::str::from_utf8(bytes).ok()?;
    let version = version_from_frontmatter(text)?;
    let mut header = text.lines().skip(1);
    let declarations = header
        .by_ref()
        .take_while(|line| line.trim() != "---")
        .filter(|line| line.trim_start().starts_with("version:"))
        .count();
    if declarations != 1 || !text.lines().skip(1).any(|line| line.trim() == "---") {
        return None;
    }
    let mut parts = version.split('.');
    let mut numbers = [0; 3];
    for n in &mut numbers {
        let part = parts.next()?;
        *n = part.parse().ok()?;
        if n.to_string() != part {
            return None;
        }
    }
    parts.next().is_none().then_some(numbers)
}

pub(super) fn older_entry(old: &Path, a: &[u8], live: &Path, b: &[u8]) -> bool {
    // A second version authority or a provider-specific suffix requires review.
    matches!((release(a), release(b)), (Some(x), Some(y)) if x < y)
        && [old, live].iter().all(|p| {
            matches!(
                safe_fs::path_entry_exists(&p.join("manifest.json")),
                Ok(false)
            )
        })
}

pub(super) fn upgrade(
    guard: &PeerSyncGuard,
    store: &SkillStore,
    live: &Path,
    path: &Path,
    sample: &Observation,
    original: &EnablePathIdentity,
    commit: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let old = safe_content(path)?;
    ensure!(
        peer_sync::snapshot_fingerprint(&old) == sample.fingerprint,
        "LOCAL_CHANGED"
    );
    let rules = sync_engine::read_ignore_rules(live)?;
    let patterns = content_hash::load_ignore_patterns(live);
    ensure!(
        content_hash::load_ignore_patterns(path)
            .iter()
            .all(|r| patterns.contains(r)),
        "LOCAL_RULES"
    );
    let base = store
        .db_path()
        .parent()
        .context("Missing database parent")?
        .join("historical-skill-backups");
    for dir in [path, live] {
        managed_folders::ensure_separate(&base, dir.parent().context("Missing skill parent")?)?;
    }
    if !safe_fs::path_entry_exists(&base)? {
        fs::create_dir(&base)?;
    }
    ensure!(local_inventory::plain_directory(&base), "UNSAFE_BACKUP");
    // A locked file may cause repeated retries. Reuse only a verified backup
    // of this exact source, payload and exclusion policy, never overwrite it.
    let mut key = Sha256::new();
    key.update(path.as_os_str().as_encoded_bytes());
    key.update([0]);
    key.update(&sample.fingerprint);
    key.update(&sample.rules);
    let folder = base.join(format!("{:x}", key.finalize()));
    let backup = folder.join(path.file_name().context("Missing skill name")?);
    if !safe_fs::path_entry_exists(&folder)? {
        fs::create_dir(&folder)?;
        fs::create_dir(&backup)?;
        sync_engine::copy_dir_recursive(path, &backup)?;
        if safe_fs::path_entry_exists(&path.join(".skillignore"))? {
            fs::write(backup.join(".skillignore"), &sample.rules)?;
        }
    }
    ensure!(local_inventory::plain_directory(&backup), "UNSAFE_BACKUP");
    ensure!(
        safe_content(&backup)? == old && sync_engine::read_ignore_rules(&backup)? == sample.rules,
        "BACKUP_CHANGED"
    );
    ensure!(
        history_enabled(store)?
            && older_entry(
                path,
                &local_inventory::entry_bytes(path)?,
                live,
                &local_inventory::entry_bytes(live)?
            )
            && sync_engine::read_ignore_rules(live)? == rules
            && peer_sync::snapshot_fingerprint(&safe_content(live)?) == sample.destination()
            && sync_engine::read_ignore_rules(path)? == sample.rules
            && safe_content(path)? == old
            && enable_path_identity_matches(path, original)?,
        "LOCAL_CHANGED"
    );
    log::info!("[live] verified historical backup {}", backup.display());
    sync_engine::copy_and_commit(guard, live, path, true, commit)?;
    Ok(())
}
