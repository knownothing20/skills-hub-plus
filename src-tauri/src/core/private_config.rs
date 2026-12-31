//! Per-copy private configuration declared by a Skill. Each location keeps its
//! own keys. Only the presence of the declared entries is checked; their
//! contents are never read, copied or reported.
use super::{
    bot_sync::TOOL as BOT_TOOL,
    skill_store::{SkillStore, SkillTargetRecord},
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Read,
    path::{Component, Path},
};

pub const DECLARATION: &str = "skill-private.json";
const LIMIT: u64 = 64 * 1024;
const MAX_ENTRIES: usize = 16;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Declaration {
    schema_version: u32,
    #[serde(default)]
    requires: Requires,
    setup: Option<Setup>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Requires {
    #[serde(default)]
    app: Vec<String>,
    #[serde(default)]
    bot: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Setup {
    doc: String,
    section: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PrivateConfig {
    declared: bool,
    valid: bool,
    setup_doc: Option<String>,
    setup_section: Option<String>,
    targets: Vec<CopyState>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CopyState {
    tool: String,
    instance: String,
    path: String,
    state: &'static str,
    missing: Vec<String>,
}

impl PrivateConfig {
    fn empty(declared: bool, valid: bool) -> Self {
        Self {
            declared,
            valid,
            setup_doc: None,
            setup_section: None,
            targets: vec![],
        }
    }
}

/// A forward-slash path below the Skill folder, without drive, stream or parent parts.
fn relative(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 200
        && !value.contains(|c: char| c == '\\' || c == ':')
        && !value.chars().any(char::is_control)
        && Path::new(value)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
}

fn load(dir: &Path) -> Result<Option<Declaration>> {
    let path = dir.join(DECLARATION);
    let meta = match fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).context("Read private declaration"),
    };
    ensure!(
        meta.is_file() && meta.len() <= LIMIT,
        "Invalid private declaration"
    );
    let mut bytes = Vec::new();
    fs::File::open(&path)?
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)?;
    let text = std::str::from_utf8(&bytes)?;
    let doc: Declaration = serde_json::from_str(text.trim_start_matches('\u{feff}'))?;
    ensure!(doc.schema_version == 1, "Unsupported private declaration");
    ensure!(
        doc.requires.app.len() + doc.requires.bot.len() <= MAX_ENTRIES
            && doc
                .requires
                .app
                .iter()
                .chain(&doc.requires.bot)
                .all(|e| relative(e)),
        "Invalid private entry"
    );
    if let Some(setup) = &doc.setup {
        ensure!(relative(&setup.doc), "Invalid setup document");
        ensure!(
            setup.section.as_deref().is_none_or(|s| !s.trim().is_empty()
                && s.len() <= 200
                && !s.chars().any(char::is_control)),
            "Invalid setup section"
        );
    }
    Ok(Some(doc))
}

fn redirected(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

// A link may point at a key kept elsewhere, so follow it; empty entries do not count.
fn present(path: &Path) -> bool {
    match fs::metadata(path) {
        Ok(meta) if meta.is_file() => meta.len() > 0,
        Ok(meta) if meta.is_dir() => fs::read_dir(path).is_ok_and(|mut e| e.next().is_some()),
        _ => false,
    }
}

fn inspect(target: &SkillTargetRecord, required: &[String]) -> (&'static str, Vec<String>) {
    if required.is_empty() {
        return ("not_needed", vec![]);
    }
    let root = Path::new(&target.target_path);
    match fs::symlink_metadata(root) {
        // A linked copy shares the private files of its link target.
        Ok(meta) if redirected(&meta) => return ("linked", vec![]),
        Ok(meta) if meta.is_dir() && target.status != "disabled" => {}
        _ => return ("offline", vec![]),
    }
    let missing: Vec<String> = required
        .iter()
        .filter(|entry| !present(&root.join(entry)))
        .cloned()
        .collect();
    let state = if missing.is_empty() {
        "configured"
    } else {
        "pending"
    };
    (state, missing)
}

pub fn private_config(store: &SkillStore, skill_id: &str) -> Result<PrivateConfig> {
    let skill = store
        .get_skill_by_id(skill_id)?
        .with_context(|| format!("SKILL_NOT_FOUND|{skill_id}"))?;
    let central = Path::new(&skill.central_path);
    let doc = match load(central) {
        Ok(Some(doc)) => doc,
        Ok(None) => return Ok(PrivateConfig::empty(false, true)),
        Err(e) => {
            log::warn!("[private] {} declaration ignored: {e:#}", skill.name);
            return Ok(PrivateConfig::empty(true, false));
        }
    };
    let requires = doc.requires;
    let (setup_doc, setup_section) = match doc.setup {
        Some(setup) if fs::metadata(central.join(&setup.doc)).is_ok_and(|m| m.is_file()) => {
            (Some(setup.doc), setup.section)
        }
        _ => (None, None),
    };
    let targets = store
        .list_skill_targets(skill_id)?
        .iter()
        .map(|target| {
            let required = if target.tool == BOT_TOOL {
                &requires.bot
            } else {
                &requires.app
            };
            let (state, missing) = inspect(target, required);
            CopyState {
                tool: target.tool.clone(),
                instance: target.instance.clone(),
                path: target.target_path.clone(),
                state,
                missing,
            }
        })
        .collect();
    Ok(PrivateConfig {
        declared: true,
        valid: true,
        setup_doc,
        setup_section,
        targets,
    })
}

#[cfg(test)]
#[path = "tests/private_config.rs"]
mod tests;
