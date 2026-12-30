//! Fold only one-to-one host/provider observations. The cache keeps both
//! originals so a change of source or later evidence can undo a pairing.
use super::{Record, UsageEvent, UsageSnapshot};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

type Fingerprint = [u8; 32];

// v1 cached SHA256(call). Append an optional provider session fingerprint in
// the same private blob. A trailing byte identifies a long host call ID
// for the narrow fallback when only the current session handle is available.
// No raw session/call IDs, paths or messages leave Rust.
pub(super) fn identity(record: &Record) -> Vec<u8> {
    let mut bytes = Sha256::digest(record.call.as_bytes()).to_vec();
    if let Some(session) = record.provider_session.as_deref().filter(|s| !s.is_empty()) {
        bytes.extend_from_slice(&Sha256::digest(session.as_bytes()));
        if record.engine.is_some() && record.call.len() >= 16 {
            bytes.push(1);
        }
    }
    bytes
}

#[derive(Clone, Copy)]
struct Entry {
    index: usize,
    session: Option<Fingerprint>,
    long_call: bool,
}

// Repeated short IDs and multi-file reads must not yield a many-to-many join.
// Keep a bounded collision group and leave ambiguous observations intact.
const MAX_GROUP: usize = 16;
#[derive(Default)]
pub(super) struct Mirrors(HashMap<Fingerprint, Vec<Entry>>);

impl Mirrors {
    pub(super) fn observe(&mut self, key: &[u8], index: usize, event: &UsageEvent) {
        let host = event.app == "Orca";
        if !matches!(key.len(), 32 | 64 | 65) || (event.bot.is_none() && (host || key.len() == 32))
        {
            return;
        }
        let Ok(call) = Fingerprint::try_from(&key[..32]) else {
            return;
        };
        let entries = if host {
            self.0.entry(call).or_default()
        } else if let Some(entries) = self.0.get_mut(&call) {
            entries
        } else {
            return;
        };
        if entries.len() <= MAX_GROUP {
            entries.push(Entry {
                index,
                session: key.get(32..64).and_then(|s| s.try_into().ok()),
                long_call: key.get(64) == Some(&1),
            });
        }
    }

    pub(super) fn combine(self, snapshot: &mut UsageSnapshot) {
        let events = &mut snapshot.events;
        let mut pairs = Vec::new();
        for group in self
            .0
            .values()
            .filter(|g| (2..=MAX_GROUP).contains(&g.len()))
        {
            for &host in group.iter().filter(|e| events[e.index].app == "Orca") {
                let mut peers = group.iter().filter(|p| compatible(host, **p, events));
                let Some(&peer) = peers.next() else { continue };
                if peers.next().is_some()
                    || group
                        .iter()
                        .filter(|h| compatible(**h, peer, events))
                        .count()
                        != 1
                {
                    continue;
                }
                pairs.push((host.index, peer.index));
            }
        }
        let mut removed = HashSet::with_capacity(pairs.len());
        for (h, p) in pairs {
            removed.insert(p);
            if let Some(source) = snapshot.sources.iter_mut().find(|s| s.app == events[p].app) {
                source.mirrored += 1;
            }
            // A marked test at either layer must stay out of real rankings.
            if events[p].kind == "test" {
                events[h].kind = "test".to_owned();
            }
            if events[h].version.is_none() {
                events[h].version = events[p].version.clone();
            }
            if events[h].origin == "unknown" {
                events[h].origin = events[p].origin.clone();
            }
            // The current session provider may postdate this particular call.
            if events[p].app == "Codex" {
                events[h].engine = Some("codex".into());
            } else if events[h].engine.as_deref() != Some("opencode2") {
                events[h].engine = Some("opencode".into());
            }
        }
        let mut index = 0;
        events.retain(|_| {
            let keep = !removed.contains(&index);
            index += 1;
            keep
        });
        for source in &mut snapshot.sources {
            source.oldest_at = events
                .iter()
                .rev()
                .find(|e| e.app == source.app)
                .map(|e| e.at);
        }
    }
}

fn compatible(host: Entry, peer: Entry, events: &[UsageEvent]) -> bool {
    let (h, p) = (&events[host.index], &events[peer.index]);
    if h.app != "Orca"
        || !matches!(p.app.as_str(), "Codex" | "OpenCode")
        || h.name != p.name
        || h.bot.is_none()
        || (p.bot.is_some() && p.bot != h.bot)
        || (h.kind != p.kind && h.kind != "test" && p.kind != "test")
        || (h.origin != "unknown" && p.origin != "unknown" && h.origin != p.origin)
        || (h.version.is_some() && p.version.is_some() && h.version != p.version)
    {
        return false;
    }
    let delta = h.at.abs_diff(p.at);
    match (host.session, peer.session) {
        (Some(a), Some(b)) if a == b => delta < 60_000,
        // Orca's handle chain describes the session now. A historical call can
        // predate a provider switch. Require a unique, tightly timed pair.
        (Some(_), Some(_)) => host.long_call && p.bot == h.bot && delta < 1_000,
        _ => p.bot == h.bot && delta < 2_000,
    }
}
