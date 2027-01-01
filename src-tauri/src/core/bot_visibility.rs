//! Read-only view of the Skill folders a Bot engine scans under its published
//! discovery rules. Compare bounded public entry points for collisions only.
//! Never execute a launcher or infer what an existing session loaded.
use super::*;

/// Bot key -> engine the user last reviewed. Separate from the assignment policy.
const SEEN: &str = "bot_engine_seen_v1";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineView {
    bot_key: String,
    engine: String,
    seen_engine: Option<String>,
    known_engine: bool,
    /// One of the engine's project paths resolves to the Hub-managed Bot folder.
    reads_folder: bool,
    shared: Vec<String>,
    issues: Vec<EngineIssue>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineIssue {
    skill: String,
    kind: &'static str,
    sources: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    comparison: Option<&'static str>,
}

struct Layout {
    project: &'static [&'static str],
    user: &'static [&'static str],
    // The engine also walks parent directories of its working directory.
    ancestors: bool,
}

// Codex: https://learn.chatgpt.com/docs/build-skills
static CODEX: Layout = Layout {
    project: &[".agents"],
    user: &[".agents", ".codex"],
    ancestors: false,
};
// OpenCode: https://opencode.ai/docs/skills
static OPENCODE: Layout = Layout {
    project: &[".opencode", ".claude", ".agents"],
    user: &[".claude", ".agents", ".config/opencode"],
    ancestors: true,
};
static CLAUDE: Layout = Layout {
    project: &[".claude"],
    user: &[".claude"],
    ancestors: false,
};

// Unknown engines are reported as such instead of guessing their folders.
fn layout(engine: &str) -> Option<&'static Layout> {
    match engine {
        "codex" => Some(&CODEX),
        "opencode" | "opencode2" => Some(&OPENCODE),
        "claude" | "claude-code" => Some(&CLAUDE),
        _ => None,
    }
}

fn names(root: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let found = !name.starts_with('.')
                && safe_fs::validate_skill_name(&name).is_ok()
                && fs::metadata(entry.path().join("SKILL.md")).is_ok_and(|m| m.is_file());
            found.then_some(name)
        })
        .collect()
}

fn label(home: &Path, path: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) => format!("~/{}", rest.to_string_lossy().replace('\\', "/")),
        Err(_) => path.to_string_lossy().into_owned(),
    }
}

fn inspect(bot: &Bot, home: &Path, bound: &Set<String>, seen_engine: Option<String>) -> EngineView {
    let paths = layout(&bot.engine);
    let folder = fs::canonicalize(&bot.root).ok();
    let mut found: Map<String, Vec<(String, PathBuf)>> = Map::new();
    let mut roots = Set::new();
    let mut shared = Set::new();
    let mut reads_folder = false;
    if let (Some(paths), Some(dir)) = (paths, bot.root.parent()) {
        let mut levels = vec![dir.to_path_buf()];
        if paths.ancestors {
            levels.extend(
                dir.ancestors()
                    .skip(1)
                    .take_while(|p| p.starts_with(home) && *p != home)
                    .map(Path::to_path_buf),
            );
        }
        let mut sources = vec![];
        for level in &levels {
            for part in paths.project {
                sources.push((level.join(part).join("skills"), false));
            }
        }
        for part in paths.user {
            sources.push((home.join(part).join("skills"), true));
        }
        for (path, user) in sources {
            // Links and parent walks can reach one folder twice; count it once.
            let Ok(real) = fs::canonicalize(&path) else {
                continue;
            };
            if !roots.insert(real.clone()) {
                continue;
            }
            let name = if folder.as_ref() == Some(&real) {
                reads_folder = true;
                "bot".to_owned()
            } else if path.starts_with(dir) {
                path.strip_prefix(dir)
                    .map(|p| p.to_string_lossy().replace('\\', "/"))
                    .unwrap_or_default()
            } else {
                label(home, &path)
            };
            for skill in names(&path) {
                if user {
                    shared.insert(skill.clone());
                }
                let entry = real.join(&skill);
                found.entry(skill).or_default().push((name.clone(), entry));
            }
        }
    }
    let mut issues = vec![];
    for (skill, entries) in found {
        let (sources, paths): (Vec<_>, Vec<_>) = entries.into_iter().unzip();
        let comparison =
            (paths.len() > 1).then(|| crate::core::local_inventory::compare_entries(&paths));
        let kind = if comparison == Some("alias") {
            "alias"
        } else if sources.len() > 1 {
            "duplicate"
        } else if shared.contains(&skill) && bound.contains(&skill) {
            "bound_in_shared"
        } else if sources[0] != "bot" && !shared.contains(&skill) {
            "engine_only"
        } else {
            continue;
        };
        issues.push(EngineIssue {
            skill,
            kind,
            sources,
            comparison,
        });
    }
    EngineView {
        bot_key: bot.key.clone(),
        engine: bot.engine.clone(),
        seen_engine,
        known_engine: paths.is_some(),
        reads_folder,
        shared: shared.into_iter().collect(),
        issues,
    }
}

fn seen(store: &SkillStore) -> Result<Map<String, String>> {
    match store.get_setting(SEEN)? {
        Some(raw) => Ok(serde_json::from_str(&raw)?),
        None => Ok(Map::new()),
    }
}

pub fn engine_view(store: &SkillStore) -> Result<Vec<EngineView>> {
    engine_view_in(store, &dirs::home_dir().context("Home unavailable")?)
}

pub(super) fn engine_view_in(store: &SkillStore, home: &Path) -> Result<Vec<EngineView>> {
    let raw = store.get_setting(KEY)?;
    let policy: Policy = serde_json::from_str(raw.as_deref().unwrap_or("{}"))?;
    let seen = seen(store)?;
    // Skills whose library copy declares a per-Bot binding should not be shared.
    let bound: Set<String> = store
        .list_skills()?
        .into_iter()
        .filter(|s| runtime_health::requires_binding(Path::new(&s.central_path)))
        .map(|s| s.name)
        .collect();
    let (bots, _) = orca::discover(home, &policy, None)?;
    Ok(bots
        .iter()
        .map(|bot| inspect(bot, home, &bound, seen.get(&bot.key).cloned()))
        .collect())
}

fn valid_record(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// Record the engines the user has reviewed. Never touches assignments.
pub fn acknowledge_engines(store: &SkillStore, reviewed: Map<String, String>) -> Result<()> {
    ensure!(
        reviewed.len() <= 512
            && reviewed
                .iter()
                .all(|(key, engine)| valid_record(key) && valid_record(engine)),
        "Invalid engine record"
    );
    let _guard = lock()?;
    let mut current = seen(store)?;
    current.extend(reviewed);
    store.set_setting(SEEN, &serde_json::to_string(&current)?)
}
