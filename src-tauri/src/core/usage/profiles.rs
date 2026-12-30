//! Attribute evidence to a single Chromium profile. A request alone is a hint.
use super::{UsageEvent, UsageHint, UsageSource};
use crate::core::tool_adapters::{default_tool_adapters, InstanceRule, ToolId};
use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, Metadata};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

#[cfg(test)]
mod tests;

const MAX_ENTRIES: usize = 4096;
const MAX_FILES: usize = 256;
const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_BYTES: u64 = 16 * 1024 * 1024;
const MAX_CALLS: usize = 4096;
const MAX_LINE: usize = 1024 * 1024;
const ANCHOR_BYTES: usize = 4096;

pub(super) fn collect(
    local: &Path,
    cache: &mut Connection,
) -> Result<(Vec<UsageSource>, Vec<UsageHint>, Vec<UsageEvent>)> {
    cache.execute_batch(
        "CREATE TABLE IF NOT EXISTS profile_files (
           digest BLOB PRIMARY KEY, app TEXT NOT NULL, stamp TEXT NOT NULL,
           recognized INTEGER NOT NULL, requests TEXT NOT NULL
         )",
    )?;
    let mut sources = Vec::new();
    let mut hints = Vec::new();
    let mut events = Vec::new();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis() as i64;
    for adapter in default_tool_adapters() {
        if !matches!(adapter.id, ToolId::DoubaoWork | ToolId::Doubao) {
            continue;
        }
        let Some(rule) = adapter.instance_rule else {
            continue;
        };
        let app = adapter.display_name;
        let mut scan = Scan::default();
        scan.discover(local, rule);
        let transaction = cache.transaction()?;
        let mut seen = BTreeMap::new();
        let mut results = BTreeMap::new();
        let mut counts = BTreeMap::new();
        let mut recognized = false;
        let mut remaining = MAX_BYTES;
        'files: for file in &scan.files {
            let result = requests(&transaction, app, file, &mut remaining);
            let Ok(index) = result else {
                scan.truncated = true;
                continue;
            };
            recognized |= index.known;
            scan.truncated |= index.partial;
            for (digest, outcome) in index.results {
                if results.len() == MAX_CALLS && !results.contains_key(&digest) {
                    scan.truncated = true;
                    break 'files;
                }
                add_result(&mut results, digest, outcome);
            }
            for (digest, evidence) in index.requests {
                if let Some((_, prior)) = seen.get_mut(&digest) {
                    merge(prior, evidence);
                    continue;
                }
                if seen.len() == MAX_CALLS {
                    scan.truncated = true;
                    break 'files;
                }
                seen.insert(digest, (file.account.clone(), evidence));
            }
        }
        // Bound the cache even if old sessions are continually being replaced.
        transaction.execute(
            "DELETE FROM profile_files WHERE app=?1 AND rowid NOT IN (
               SELECT rowid FROM profile_files WHERE app=?1 ORDER BY rowid DESC LIMIT ?2
             )",
            params![app, MAX_FILES as i64],
        )?;
        transaction.commit()?;
        let mut oldest_at = None;
        for (digest, (account, evidence)) in seen {
            let outcome = results.get(&digest).and_then(|result| *result);
            let Some((at, failed, test)) =
                outcome.filter(|(at, _, _)| !evidence.conflict && *at <= now)
            else {
                *counts.entry((account, evidence.name)).or_default() += 1;
                continue;
            };
            oldest_at = Some(oldest_at.map_or(at, |old: i64| old.min(at)));
            events.push(UsageEvent {
                app: app.to_owned(),
                engine: None,
                name: evidence.name,
                bot: None,
                account: Some(account),
                at,
                kind: if test || evidence.test {
                    "test"
                } else if failed {
                    "failed"
                } else if evidence.load {
                    "loaded"
                } else {
                    "read"
                }
                .to_owned(),
                version: None,
                origin: "unknown".to_owned(),
            });
        }
        hints.extend(
            counts
                .into_iter()
                .map(|((account, name), reads)| UsageHint {
                    app: app.to_owned(),
                    account,
                    name,
                    reads,
                }),
        );
        sources.push(UsageSource {
            app: app.to_owned(),
            mirrored: 0,
            state: if recognized {
                "partial"
            } else if scan.files.is_empty() || scan.truncated {
                "unavailable"
            } else {
                "unsupported"
            },
            oldest_at,
            scan_from: None,
            history: "files",
            has_more: scan.truncated,
        });
    }
    Ok((sources, hints, events))
}

struct LogFile {
    account: String,
    skills: PathBuf,
    session: PathBuf,
    path: PathBuf,
}

#[derive(Default)]
struct Scan {
    entries: usize,
    truncated: bool,
    files: Vec<LogFile>,
}

fn redirected(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

fn directory(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir() && !redirected(&meta))
}

impl Scan {
    fn directories(&mut self, root: &Path) -> Vec<PathBuf> {
        let mut paths = Vec::new();
        let entries = match fs::read_dir(root) {
            Ok(entries) => entries,
            Err(error) => {
                self.truncated |= error.kind() != io::ErrorKind::NotFound;
                return paths;
            }
        };
        for entry in entries {
            if self.entries == MAX_ENTRIES {
                self.truncated = true;
                break;
            }
            self.entries += 1;
            match entry {
                Ok(entry) if directory(&entry.path()) => paths.push(entry.path()),
                Err(_) => self.truncated = true,
                _ => {}
            }
        }
        paths.sort_unstable();
        paths
    }

    fn discover(&mut self, local: &Path, rule: InstanceRule) {
        let base = local.join(rule.base_relative);
        if !base.is_absolute() || base.ancestors().any(|path| !directory(path)) {
            return;
        }
        for profile in self.directories(&base) {
            let Some(account) = profile.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if account.len() > 32 || !InstanceRule::is_instance_dir(account) {
                continue;
            }
            let skills = profile.join(rule.skills_suffix);
            let Some(workspace) = skills.parent() else {
                continue;
            };
            let sessions = workspace.join(".sessions");
            if !sessions
                .ancestors()
                .take_while(|p| *p != profile)
                .all(directory)
            {
                continue;
            }
            for session in self.directories(&sessions) {
                let agents = session.join("agents");
                if !directory(&agents) {
                    continue;
                }
                for agent in self.directories(&agents) {
                    let system = agent.join("system");
                    let path = system.join("trajectory.jsonl");
                    if !directory(&system)
                        || !fs::symlink_metadata(&path)
                            .is_ok_and(|meta| meta.is_file() && !redirected(&meta))
                    {
                        continue;
                    }
                    if self.files.len() == MAX_FILES {
                        self.truncated = true;
                        return;
                    }
                    self.files.push(LogFile {
                        account: account.to_owned(),
                        skills: skills.clone(),
                        session: session.clone(),
                        path,
                    });
                }
            }
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Evidence {
    name: String,
    load: bool,
    test: bool,
    conflict: bool,
}

type Requests = BTreeMap<String, Evidence>;
// A conflicting result stays ambiguous even if a later mirror repeats one outcome.
type Outcome = (i64, bool, bool);
type Results = BTreeMap<String, Option<Outcome>>;

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct FileIndex {
    known: bool,
    partial: bool,
    requests: Requests,
    results: Results,
    // Only complete JSONL boundaries can be resumed. Never retain raw log bytes.
    anchor: Option<String>,
}

fn add_result(results: &mut Results, key: String, outcome: Option<Outcome>) {
    results
        .entry(key)
        .and_modify(|prior| {
            *prior = match (*prior, outcome) {
                (Some((a, failed, test)), Some((b, other_failed, other_test)))
                    if a == b && failed == other_failed =>
                {
                    Some((a, failed, test || other_test))
                }
                _ => None,
            };
        })
        .or_insert(outcome);
}

fn merge(prior: &mut Evidence, next: Evidence) {
    prior.test |= next.test;
    prior.conflict |= next.conflict || prior.name != next.name || prior.load != next.load;
}

fn stamp(meta: &Metadata) -> Result<String> {
    let time = meta.modified()?.duration_since(std::time::UNIX_EPOCH)?;
    // v3 preserves results separately so a mirror can contain only a completion.
    Ok(format!("v3:{}:{}", meta.len(), time.as_nanos()))
}

fn requests(
    cache: &Connection,
    app: &str,
    log: &LogFile,
    remaining: &mut u64,
) -> Result<FileIndex> {
    let meta = fs::symlink_metadata(&log.path)?;
    anyhow::ensure!(meta.is_file() && !redirected(&meta));
    let fingerprint = stamp(&meta)?;
    let key = Sha256::digest(log.path.as_os_str().as_encoded_bytes());
    let cached = cache
        .query_row(
            "SELECT stamp, requests FROM profile_files WHERE digest=?1 AND app=?2",
            params![&key[..], app],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()?;
    let mut previous = None;
    if let Some((stamp, data)) = cached {
        if let Some((length, _)) = stamp.strip_prefix("v3:").and_then(|s| s.split_once(':')) {
            if let Ok(index) = serde_json::from_str::<FileIndex>(&data) {
                if stamp == fingerprint {
                    return Ok(index);
                }
                if let Ok(length) = length.parse::<u64>() {
                    if length >= ANCHOR_BYTES as u64
                        && length < meta.len()
                        && index.anchor.is_some()
                    {
                        previous = Some((length, index));
                    }
                }
            }
        }
    }
    let mut options = fs::File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let mut file = options.open(&log.path)?;
    let opened = file.metadata()?;
    anyhow::ensure!(opened.is_file() && !redirected(&opened) && stamp(&opened)? == fingerprint);
    let mut index = FileIndex::default();
    let mut offset = 0;
    let mut anchor = [0; ANCHOR_BYTES];
    if let Some((length, prior)) = previous {
        anyhow::ensure!(*remaining >= ANCHOR_BYTES as u64);
        *remaining -= ANCHOR_BYTES as u64;
        file.seek(SeekFrom::Start(length - ANCHOR_BYTES as u64))?;
        file.read_exact(&mut anchor)?;
        if prior.anchor.as_deref() == Some(hex::encode(Sha256::digest(anchor)).as_str()) {
            offset = length;
            index = prior;
        }
    }
    let tail_only = meta.len() - offset > MAX_FILE_BYTES;
    if tail_only {
        offset = meta.len() - MAX_FILE_BYTES;
        index = FileIndex {
            partial: true,
            ..FileIndex::default()
        };
    }
    let length = meta.len() - offset;
    anyhow::ensure!(length <= *remaining);
    *remaining -= length;
    file.seek(SeekFrom::Start(offset))?;
    let mut bytes = Vec::new();
    (&mut file).take(length).read_to_end(&mut bytes)?;
    anyhow::ensure!(bytes.len() as u64 == length && stamp(&file.metadata()?)? == fingerprint);
    let start = if tail_only {
        bytes
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(bytes.len(), |pos| pos + 1)
    } else {
        0
    };
    parse(log, &bytes[start..], &mut index)?;
    index.anchor = if bytes.ends_with(b"\n") && meta.len() >= ANCHOR_BYTES as u64 {
        if bytes.len() >= ANCHOR_BYTES {
            anchor.copy_from_slice(&bytes[bytes.len() - ANCHOR_BYTES..]);
        } else {
            anchor.copy_within(bytes.len().., 0);
            anchor[ANCHOR_BYTES - bytes.len()..].copy_from_slice(&bytes);
        }
        Some(hex::encode(Sha256::digest(anchor)))
    } else {
        None
    };
    cache.execute(
        "INSERT OR REPLACE INTO profile_files VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            &key[..],
            app,
            fingerprint,
            index.known,
            serde_json::to_string(&index)?
        ],
    )?;
    Ok(index)
}

fn parse(log: &LogFile, bytes: &[u8], index: &mut FileIndex) -> Result<()> {
    for line in bytes.split(|byte| *byte == b'\n') {
        if line.len() > MAX_LINE {
            index.partial = true;
            continue;
        }
        let Ok(record) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        if record["role"] == "tool" {
            if let (Some(key), Some(outcome)) =
                (call_key(log, &record["tool_call_id"]), completion(&record))
            {
                add_result(&mut index.results, key, Some(outcome));
                anyhow::ensure!(index.results.len() <= MAX_CALLS);
            }
            continue;
        }
        if record["role"] != "assistant" {
            continue;
        }
        let Some(calls) = record["tool_calls"].as_array() else {
            continue;
        };
        index.known = true;
        for call in calls {
            let function = &call["function"];
            if call["type"] != "function" {
                continue;
            }
            let load = match function["name"].as_str() {
                Some("Read") => false,
                Some("Skill" | "load_skill") => true,
                _ => continue,
            };
            let Some(key) = call_key(log, &call["id"]) else {
                continue;
            };
            let decoded;
            let args = match &function["arguments"] {
                Value::Object(_) => &function["arguments"],
                Value::String(raw) => {
                    let Ok(value) = serde_json::from_str::<Value>(raw) else {
                        continue;
                    };
                    decoded = value;
                    &decoded
                }
                _ => continue,
            };
            let Some(name) = args["file_path"]
                .as_str()
                .and_then(|path| skill_name(&log.skills, path))
            else {
                continue;
            };
            let evidence = Evidence {
                name,
                load,
                test: marked_test(&record) || marked_test(call),
                conflict: false,
            };
            match index.requests.entry(key) {
                std::collections::btree_map::Entry::Occupied(mut entry) => {
                    merge(entry.get_mut(), evidence)
                }
                std::collections::btree_map::Entry::Vacant(entry) => {
                    entry.insert(evidence);
                }
            }
            anyhow::ensure!(index.requests.len() <= MAX_CALLS);
        }
    }
    Ok(())
}

fn call_key(log: &LogFile, value: &Value) -> Option<String> {
    let id = value
        .as_str()
        .filter(|id| !id.is_empty() && id.len() <= 512)?;
    let mut hash = Sha256::new();
    hash.update(log.session.as_os_str().as_encoded_bytes());
    hash.update([0]);
    hash.update(id);
    Some(hex::encode(hash.finalize()))
}

fn marked_test(record: &Value) -> bool {
    record["isTest"] == true || record["test"] == true
}

fn completion(record: &Value) -> Option<Outcome> {
    let time = record["timestamp"].as_i64()?;
    let at = match time {
        946684800..=9999999999 => time * 1000,
        946684800000..=9999999999999 => time,
        _ => return None,
    };
    let status = match record["status"].as_str() {
        Some("success" | "completed") => Some(false),
        Some("failed" | "error") => Some(true),
        None if record["status"].is_null() => None,
        _ => return None,
    };
    let success = record["success"].as_bool().map(|value| !value);
    if status.is_some() && success.is_some() && status != success {
        return None;
    }
    let failed = status.or(success)?;
    if !failed
        && (record["is_error"] == true || record["isError"] == true || !record["error"].is_null())
    {
        return None;
    }
    Some((at, failed, marked_test(record)))
}

fn skill_name(skills: &Path, path: &str) -> Option<String> {
    let path = path.replace('\\', "/");
    let (parent, entry) = path.rsplit_once('/')?;
    let (root, name) = parent.rsplit_once('/')?;
    let expected = skills.to_str()?.replace('\\', "/");
    let matches = if cfg!(windows) {
        root.eq_ignore_ascii_case(&expected)
    } else {
        root == expected
    };
    (matches
        && entry.eq_ignore_ascii_case("SKILL.md")
        && name.len() <= 255
        && !name.contains(':')
        && crate::core::safe_fs::validate_skill_name(name).is_ok())
    .then(|| name.to_owned())
}
