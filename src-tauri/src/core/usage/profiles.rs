//! Chromium profile trajectories contain requests, without a reliable timestamp
//! or a completion signal. Keep their counts separate from dated usage events.
use super::{UsageHint, UsageSource};
use crate::core::tool_adapters::{default_tool_adapters, InstanceRule, ToolId};
use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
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
) -> Result<(Vec<UsageSource>, Vec<UsageHint>)> {
    cache.execute_batch(
        "CREATE TABLE IF NOT EXISTS profile_files (
           digest BLOB PRIMARY KEY, app TEXT NOT NULL, stamp TEXT NOT NULL,
           recognized INTEGER NOT NULL, requests TEXT NOT NULL
         )",
    )?;
    let mut sources = Vec::new();
    let mut hints = Vec::new();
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
        let mut seen = HashSet::new();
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
            for (digest, name) in requests {
                if seen.contains(&digest) {
                    continue;
                }
                if seen.len() == MAX_CALLS {
                    scan.truncated = true;
                    break 'files;
                }
                seen.insert(digest);
                *counts.entry((file.account.clone(), name)).or_default() += 1;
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
            oldest_at: None,
            has_more: scan.truncated,
        });
    }
    Ok((sources, hints))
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

type Requests = BTreeMap<String, String>;

fn stamp(meta: &Metadata) -> Result<String> {
    let time = meta.modified()?.duration_since(std::time::UNIX_EPOCH)?;
    Ok(format!("{}:{}", meta.len(), time.as_nanos()))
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
        if record["role"] != "assistant" {
            continue;
        }
        let Some(calls) = record["tool_calls"].as_array() else {
            continue;
        };
        known = true;
        for call in calls {
            let function = &call["function"];
            if call["type"] != "function" || function["name"] != "Read" {
                continue;
            }
            let Some(id) = call["id"]
                .as_str()
                .filter(|id| !id.is_empty() && id.len() <= 512)
            else {
                continue;
            };
            let Some(args) = function["arguments"].as_str() else {
                continue;
            };
            let Ok(args) = serde_json::from_str::<Value>(args) else {
                continue;
            };
            let Some(name) = args["file_path"]
                .as_str()
                .and_then(|path| skill_name(&log.skills, path))
            else {
                continue;
            };
            let mut hash = Sha256::new();
            hash.update(log.session.as_os_str().as_encoded_bytes());
            hash.update([0]);
            hash.update(id);
            requests.entry(hex::encode(hash.finalize())).or_insert(name);
            anyhow::ensure!(requests.len() <= MAX_CALLS);
        }
    }
    Ok((known, requests))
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
