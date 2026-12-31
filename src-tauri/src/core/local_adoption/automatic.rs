use super::{
    bot_sync, installer, local_inventory, peer_sync, publish_source, safe_content, safe_fs,
    sync_engine, LocalSkill, SkillRecord, SkillStore,
};
use anyhow::{ensure, Context, Result};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

// A profile can change owner in place. A change to the account, provider,
// rules or public payload restarts the stability interval.
#[derive(PartialEq)]
pub(super) struct Observation {
    kind: String,
    key: String,
    identity: String,
    provider: String,
    pub(super) rules: String,
    pub(super) fingerprint: String,
    pub(super) upgrade_to: Option<String>,
}

impl Observation {
    pub(super) fn destination(&self) -> &str {
        self.upgrade_to.as_deref().unwrap_or(&self.fingerprint)
    }

    fn read(source: &LocalSkill) -> Result<Self> {
        ensure!(!source.conflict, "AMBIGUOUS_OWNER");
        match source.kind.as_str() {
            "account" => ensure!(!source.identity.is_empty(), "UNKNOWN_ACCOUNT"),
            "bot" => ensure!(!source.key.is_empty(), "UNKNOWN_BOT"),
            "tool" => {}
            _ => anyhow::bail!("UNKNOWN_SOURCE"),
        }
        let path = &source.path;
        ensure!(
            path.join("SKILL.md").symlink_metadata()?.len() <= peer_sync::MAX_FILE_BYTES,
            "OVERSIZED_ENTRY"
        );
        let (name, _) = installer::validate_real_skill_tree(path)?;
        ensure!(name == source.name, "LOCAL_NAME_MISMATCH");
        let rules = sync_engine::read_ignore_rules(path)?;
        let private: Vec<_> = bot_sync::PRIVATE.lines().map(str::to_owned).collect();
        let content = peer_sync::checked_snapshot_with_rules(path, &private)?;
        ensure!(
            content.contains_key("SKILL.md") && content.len() <= peer_sync::MAX_FILES_PER_SKILL,
            "INVALID_LOCAL_CONTENT"
        );
        Ok(Self {
            kind: source.kind.clone(),
            key: source.key.clone(),
            identity: source.identity.clone(),
            provider: source.tool.clone(),
            rules,
            fingerprint: peer_sync::snapshot_fingerprint(&content),
            upgrade_to: None,
        })
    }
}

type Candidates = BTreeMap<PathBuf, (LocalSkill, Observation)>;

fn matching(
    store: &SkillStore,
    central: &Path,
    rows: Vec<LocalSkill>,
    existing: Option<&SkillRecord>,
    allow_history: bool,
) -> Result<Candidates> {
    let mut accepted = BTreeMap::new();
    let mut slots = BTreeSet::new();
    let mut expected = None;
    let mut declared = None;
    let mut older = BTreeSet::new();
    let mut history = Vec::new();
    if let Some(skill) = existing {
        let path = safe_fs::direct_skill_child(central, &skill.name)?;
        ensure!(
            skill.enabled && Path::new(&skill.central_path) == path,
            "SKILL_CHANGED"
        );
        // Most collisions differ in SKILL.md. Avoid hashing their payloads on
        // every event. A matching header alone is never enough to link.
        let bytes = local_inventory::entry_bytes(&path)?;
        let mut identical_entry = false;
        for row in &rows {
            let Ok(local) = local_inventory::entry_bytes(&row.path) else {
                continue;
            };
            if local == bytes {
                identical_entry = true;
            } else if allow_history
                && row.name == skill.name
                && super::history::older_entry(&row.path, &local, &path, &bytes)
            {
                older.insert(row.path.clone());
            }
        }
        if !older.is_empty() {
            history = store.get_baseline_history(&skill.id, 5)?;
        }
        if !identical_entry && history.is_empty() {
            return Ok(accepted);
        }
        let content = safe_content(&path)?;
        let baseline: BTreeMap<_, _> = store
            .get_skill_baseline(&skill.id)?
            .into_iter()
            .map(|(rel, hash, size)| (rel, (hash, size)))
            .collect();
        if baseline.is_empty() {
            history.clear();
        }
        ensure!(
            content == baseline
                || (baseline.is_empty() && store.list_skill_targets(&skill.id)?.is_empty()),
            "BASELINE_CHANGED"
        );
        // Attaching while another active peer is edited would allow its
        // pending update to silently replace the newly joined source.
        for peer in store.list_skill_targets(&skill.id)? {
            if peer.status != "disabled" {
                crate::commands::verify_bound_target(store, &peer)?;
                ensure!(
                    safe_content(Path::new(&peer.target_path))? == content,
                    "PEER_CHANGED"
                );
            }
        }
        expected = Some(peer_sync::snapshot_fingerprint(&content));
        declared = Some(skill.name.clone());
    }
    for row in rows {
        ensure!(
            slots.insert((row.kind.clone(), row.tool.clone(), row.key.clone())),
            "AMBIGUOUS_SLOT"
        );
        let mut sample = match Observation::read(&row) {
            Ok(sample) => sample,
            Err(_) if existing.is_some() => continue,
            Err(err) => return Err(err),
        };
        if *declared.get_or_insert_with(|| row.name.clone()) != row.name
            || *expected.get_or_insert_with(|| sample.fingerprint.clone()) != sample.fingerprint
        {
            // Without an authoritative library version, do not pick a winner.
            ensure!(existing.is_some(), "LOCAL_CONFLICT");
            if !older.contains(&row.path) || !history.contains(&sample.fingerprint) {
                continue;
            }
            sample.upgrade_to = expected.clone();
        }
        accepted.insert(row.path.clone(), (row, sample));
    }
    Ok(accepted)
}

fn candidates(
    store: &SkillStore,
    home: &Path,
    central: &Path,
    only: Option<&BTreeSet<String>>,
) -> Result<Candidates> {
    let skills = store.list_skills()?;
    let allow_history = super::history_enabled(store).unwrap_or(false);
    let mut groups: BTreeMap<String, Vec<LocalSkill>> = BTreeMap::new();
    for row in local_inventory::candidates_at(store, home, only)? {
        let name = row.name.to_lowercase();
        groups.entry(name).or_default().push(row);
    }
    let mut result = BTreeMap::new();
    for (name, rows) in groups {
        let mut matches = skills.iter().filter(|s| s.name.to_lowercase() == name);
        let existing = matches.next();
        if matches.next().is_none() {
            match matching(store, central, rows, existing, allow_history) {
                Ok(group) => result.extend(group),
                Err(err) => log::debug!("[live] local group skipped: {err:#}"),
            }
        }
    }
    Ok(result)
}

#[derive(Default)]
pub(crate) struct OriginScan {
    pending: BTreeMap<PathBuf, (Observation, Instant)>,
}

impl OriginScan {
    pub(crate) fn waiting(&self) -> bool {
        !self.pending.is_empty()
    }

    pub(crate) fn observe(
        &mut self,
        store: &SkillStore,
        central: &Path,
        now: Instant,
        delay: Duration,
        only: Option<&BTreeSet<String>>,
    ) -> Result<usize> {
        let home = dirs::home_dir().context("Missing home directory")?;
        self.observe_filtered(store, &home, central, now, delay, only)
    }

    #[cfg(test)]
    pub(super) fn observe_at(
        &mut self,
        store: &SkillStore,
        home: &Path,
        central: &Path,
        now: Instant,
        delay: Duration,
    ) -> Result<usize> {
        self.observe_filtered(store, home, central, now, delay, None)
    }

    pub(super) fn observe_filtered(
        &mut self,
        store: &SkillStore,
        home: &Path,
        central: &Path,
        now: Instant,
        delay: Duration,
        only: Option<&BTreeSet<String>>,
    ) -> Result<usize> {
        installer::check_central(central)?;
        // Always recheck every pending group, even when another name woke us.
        // All enabled sources remain in scope for collision detection.
        let scope = only.map(|names| {
            let mut scope = names.clone();
            scope.extend(
                self.pending
                    .keys()
                    .filter_map(|p| p.file_name()?.to_str().map(str::to_lowercase)),
            );
            scope
        });
        if scope.as_ref().is_some_and(BTreeSet::is_empty) {
            return Ok(0);
        }
        let rows = candidates(store, home, central, scope.as_ref())?;
        let previous = std::mem::take(&mut self.pending);
        let mut added = 0;
        for (path, (row, sample)) in rows {
            let since = previous
                .get(&path)
                .filter(|(last, _)| *last == sample)
                .map_or(now, |(_, at)| *at);
            if now.duration_since(since) < delay {
                self.pending.insert(path, (sample, since));
                continue;
            }
            match register(store, home, central, &row, &sample) {
                Ok(()) => added += 1,
                Err(err) if err.to_string().starts_with("SYNC_BUSY|") => {
                    self.pending.insert(path, (sample, since));
                }
                Err(err) => log::warn!("[live] local registration skipped: {err:#}"),
            }
        }
        Ok(added)
    }
}

fn register(
    store: &SkillStore,
    home: &Path,
    central: &Path,
    row: &LocalSkill,
    sample: &Observation,
) -> Result<()> {
    let _mutation = safe_fs::lock_central_mutation()?;
    let _bots = bot_sync::lock()?;
    let guard = peer_sync::try_lock_peer_sync(store)?;
    // Re-discover under the same locks as manual adoption: a sibling may
    // have appeared, or an identical origin may just have seeded the library.
    let name = row.name.to_lowercase();
    let (current, checked) =
        candidates(store, home, central, Some(&BTreeSet::from([name.clone()])))?
            .remove(&row.path)
            .context("LOCAL_SOURCE_CHANGED")?;
    ensure!(checked == *sample, "LOCAL_CHANGED");
    let existing = store
        .list_skills()?
        .into_iter()
        .find(|s| s.name.to_lowercase() == name);
    publish_source(
        &guard,
        store,
        central,
        &current,
        Some(sample),
        existing.as_ref(),
    )
}
