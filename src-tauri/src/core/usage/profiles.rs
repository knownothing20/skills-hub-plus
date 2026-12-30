//! Attribute evidence to a single Chromium profile. A request alone is a hint.
use super::{UsageEvent, UsageHint, UsageSource};
use crate::core::tool_adapters::{default_tool_adapters, InstanceRule, ToolId};
use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, Metadata};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

#[cfg(test)]
mod tests;

const MAX_ENTRIES: usize = 4096;
const MAX_FILES: usize = 256;
const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_BYTES: u64 = 16 * 1024 * 1024;
const MAX_CALLS: usize = 4096;
const MAX_LINE: usize = 1024 * 1024;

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
        let mut counts = BTreeMap::new();
        let mut recognized = false;
        let mut remaining = MAX_BYTES;
        'files: for file in &scan.files {
            let result = requests(&transaction, app, file, &mut remaining);
            let Ok((known, requests)) = result else {
                scan.truncated = true;
                continue;
            };
            recognized |= known;
            for (digest, evidence) in requests {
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
        for (account, evidence) in seen.into_values() {
            let Some(at) = evidence.at.filter(|at| *at <= now) else {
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
                kind: if evidence.failed {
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
    at: Option<i64>,
    failed: bool,
    conflict: bool,
}

type Requests = BTreeMap<String, Evidence>;

// Mirrors can contain only the request. Prefer a matching completion, but
// never choose between contradictory outcomes or different targets.
fn merge(prior: &mut Evidence, next: Evidence) {
    if prior.conflict
        || next.conflict
        || prior.name != next.name
        || prior.load != next.load
        || (prior.at.is_some()
            && next.at.is_some()
            && (prior.at != next.at || prior.failed != next.failed))
    {
        prior.conflict = true;
        prior.at = None;
    } else if prior.at.is_none() {
        *prior = next;
    }
}

fn stamp(meta: &Metadata) -> Result<String> {
    let time = meta.modified()?.duration_since(std::time::UNIX_EPOCH)?;
    // Reparse unchanged files cached by the string-only request parser.
    Ok(format!("v2:{}:{}", meta.len(), time.as_nanos()))
}

fn requests(
    cache: &Connection,
    app: &str,
    log: &LogFile,
    remaining: &mut u64,
) -> Result<(bool, Requests)> {
    let meta = fs::symlink_metadata(&log.path)?;
    anyhow::ensure!(meta.is_file() && !redirected(&meta));
    let fingerprint = stamp(&meta)?;
    let key = Sha256::digest(log.path.as_os_str().as_encoded_bytes());
    let cached = cache
        .query_row(
            "SELECT recognized, requests FROM profile_files WHERE digest=?1 AND stamp=?2",
            params![&key[..], fingerprint],
            |row| Ok((row.get::<_, bool>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()?;
    if let Some((known, data)) = cached {
        return Ok((known, serde_json::from_str(&data)?));
    }
    anyhow::ensure!(meta.len() <= MAX_FILE_BYTES && meta.len() <= *remaining);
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
    *remaining -= meta.len();
    let mut bytes = Vec::new();
    (&mut file).take(meta.len()).read_to_end(&mut bytes)?;
    anyhow::ensure!(bytes.len() as u64 == meta.len() && stamp(&file.metadata()?)? == fingerprint);
    let (known, requests) = parse(log, &bytes)?;
    cache.execute(
        "INSERT OR REPLACE INTO profile_files VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            &key[..],
            app,
            fingerprint,
            known,
            serde_json::to_string(&requests)?
        ],
    )?;
    Ok((known, requests))
}

fn parse(log: &LogFile, bytes: &[u8]) -> Result<(bool, Requests)> {
    let mut known = false;
    let mut requests = Requests::new();
    for line in bytes.split(|byte| *byte == b'\n') {
        anyhow::ensure!(line.len() <= MAX_LINE);
        let Ok(record) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        if record["role"] == "tool" {
            if let Some(key) = call_key(log, &record["tool_call_id"]) {
                if let Some(request) = requests.get_mut(&key) {
                    if let Some((at, failed)) = completion(&record) {
                        merge(
                            request,
                            Evidence {
                                name: request.name.clone(),
                                load: request.load,
                                at: Some(at),
                                failed,
                                conflict: false,
                            },
                        );
                    }
                }
            }
            continue;
        }
        if record["role"] != "assistant" {
            continue;
        }
        let Some(calls) = record["tool_calls"].as_array() else {
            continue;
        };
        known = true;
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
                at: None,
                failed: false,
                conflict: false,
            };
            match requests.entry(key) {
                std::collections::btree_map::Entry::Occupied(mut entry) => {
                    merge(entry.get_mut(), evidence)
                }
                std::collections::btree_map::Entry::Vacant(entry) => {
                    entry.insert(evidence);
                }
            }
            anyhow::ensure!(requests.len() <= MAX_CALLS);
        }
    }
    Ok((known, requests))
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

fn completion(record: &Value) -> Option<(i64, bool)> {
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
    Some((at, failed))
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
