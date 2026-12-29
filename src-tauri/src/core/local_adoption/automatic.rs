use super::{
    bot_sync, installer, local_inventory, peer_sync, publish_source, safe_fs, sync_engine,
    verify_selection, LocalSkill, SkillStore,
};
use anyhow::{ensure, Context, Result};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

// The path alone is insufficient: a Bot can be replaced while files are being
// copied into its directory. A new identity or ignore policy restarts the timer.
#[derive(PartialEq)]
struct Observation {
    key: String,
    provider: String,
    rules: String,
    fingerprint: String,
}

impl Observation {
    fn read(source: &LocalSkill) -> Result<Self> {
        let path = &source.path;
        let (name, _) = installer::validate_real_skill_tree(path)?;
        ensure!(name == source.name, "LOCAL_NAME_MISMATCH");
        let rules = sync_engine::read_ignore_rules(path)?;
        let private: Vec<_> = bot_sync::PRIVATE.lines().map(str::to_owned).collect();
        let content = peer_sync::checked_snapshot_with_rules(path, &private)?;
        ensure!(
            content.contains_key("SKILL.md") && content.len() <= peer_sync::MAX_FILES_PER_SKILL,
            "INVALID_BOT_CONTENT"
        );
        Ok(Self {
            key: source.key.clone(),
            provider: source.tool.clone(),
            rules,
            fingerprint: peer_sync::snapshot_fingerprint(&content),
        })
    }
}

#[derive(Default)]
pub(crate) struct BotScan {
    pending: BTreeMap<PathBuf, (Observation, Instant)>,
}

impl BotScan {
    pub(crate) fn waiting(&self) -> bool {
        !self.pending.is_empty()
    }

    pub(crate) fn observe(
        &mut self,
        store: &SkillStore,
        central: &Path,
        now: Instant,
        delay: Duration,
    ) -> Result<usize> {
        let home = dirs::home_dir().context("Missing home directory")?;
        self.observe_at(store, &home, central, now, delay)
    }

    pub(super) fn observe_at(
        &mut self,
        store: &SkillStore,
        home: &Path,
        central: &Path,
        now: Instant,
        delay: Duration,
    ) -> Result<usize> {
        let previous = std::mem::take(&mut self.pending);
        installer::check_central(central)?;
        let mut added = 0;
        // Scan all visible origins for collisions before restricting eligibility.
        for row in local_inventory::scan_at(store, home, None)? {
            if row.kind != "bot" || row.key.is_empty() || row.conflict {
                continue;
            }
            let Ok(sample) = Observation::read(&row) else {
                continue;
            };
            let since = previous
                .get(&row.path)
                .filter(|(last, _)| *last == sample)
                .map_or(now, |(_, at)| *at);
            if now.duration_since(since) < delay {
                self.pending.insert(row.path, (sample, since));
                continue;
            }
            match register(store, home, central, &row, &sample) {
                Ok(()) => added += 1,
                Err(err) if err.to_string().starts_with("SYNC_BUSY|") => {
                    self.pending.insert(row.path, (sample, since));
                }
                Err(err) => log::warn!("[live] Bot registration skipped: {err:#}"),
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
    // Same lock order as manual adoption. Never grant another Bot or tool
    // because it happens to have the same name or the same file contents.
    let _mutation = safe_fs::lock_central_mutation()?;
    let _bots = bot_sync::lock()?;
    let guard = peer_sync::try_lock_peer_sync(store)?;
    let current = local_inventory::scan_at(store, home, Some(&row.path))?
        .into_iter()
        .next()
        .context("LOCAL_SOURCE_CHANGED")?;
    verify_selection(
        &current,
        &row.path,
        "bot",
        &row.tool,
        &row.key,
        &row.identity,
    )?;
    ensure!(
        !current.conflict && Observation::read(&current)? == *sample,
        "LOCAL_CHANGED"
    );
    publish_source(&guard, store, central, &current, Some(&sample.fingerprint))
}
