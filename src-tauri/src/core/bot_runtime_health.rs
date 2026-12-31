//! Read-only field checks on assigned native copies. A match conveys no access rights.
use super::*;
use crate::core::skill_store::SkillTargetRecord;
use std::io::Read;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeHealth {
    bot_key: String,
    skill: String,
    state: &'static str,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Declaration {
    schema_version: u32,
    requires_binding: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Binding {
    version: u32,
    bot_id: String,
    folder: String,
    #[serde(default, deserialize_with = "present")]
    agent: Option<String>,
    #[serde(default, deserialize_with = "present")]
    allowed_agents: Option<Vec<String>>,
}

// An absent field is allowed for the other schema version, but explicit null
// must not silently turn a mixed or malformed binding into a valid one.
fn present<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

fn read_document<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    const LIMIT: u64 = 64 * 1024;
    if !safe_fs::path_entry_exists(path)? {
        return Ok(None);
    }
    plain(path, false)?;
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= LIMIT, "Oversized binding document");
    Ok(Some(serde_json::from_slice(&bytes)?))
}

/// True when a library copy declares that each Bot copy needs its own binding.
pub(super) fn requires_binding(dir: &Path) -> bool {
    matches!(
        read_document::<Declaration>(&dir.join("bot-runtime.json")),
        Ok(Some(d)) if d.schema_version == 1 && d.requires_binding
    )
}

fn valid_field(value: &str) -> bool {
    !value.is_empty() && value.trim() == value && !value.chars().any(char::is_control)
}

fn inspect_copy(path: &Path, id: &str, folder: &str, engine: &str) -> Result<&'static str> {
    plain(path, true)?;
    let required = match read_document::<Declaration>(&path.join("bot-runtime.json"))? {
        Some(declaration) => {
            ensure!(
                declaration.schema_version == 1,
                "Unsupported runtime declaration"
            );
            declaration.requires_binding
        }
        None => false,
    };
    let local = path.join("local");
    let binding = if safe_fs::path_entry_exists(&local)? {
        plain(&local, true)?;
        read_document::<Binding>(&local.join("host-binding.json"))?
    } else {
        None
    };
    let Some(binding) = binding else {
        return Ok(if required { "missing" } else { "unknown" });
    };
    ensure!(
        valid_field(&binding.bot_id) && valid_field(&binding.folder),
        "Invalid binding identity"
    );
    let allowed = match (binding.version, binding.agent, binding.allowed_agents) {
        (1, Some(agent), None) if valid_field(&agent) => agent == engine,
        (2, None, Some(agents)) => {
            let mut unique = Set::new();
            ensure!(
                !agents.is_empty()
                    && agents
                        .iter()
                        .all(|a| valid_field(a) && unique.insert(a.as_str())),
                "Invalid binding engines"
            );
            unique.contains(engine)
        }
        _ => return Ok("invalid"),
    };
    Ok(if binding.bot_id != id || binding.folder != folder {
        "identity_mismatch"
    } else if !allowed {
        "engine_mismatch"
    } else {
        "matched"
    })
}

fn inspect_target(
    store: &SkillStore,
    bot: &Bot,
    target: &SkillTargetRecord,
    name: &str,
) -> &'static str {
    let path = Path::new(&target.target_path);
    if !orca::is_copy_path(bot, name, path) {
        return "invalid";
    }
    // The existing verifier checks the assignment, provider root, adoption receipt,
    // private ignore rules and Skill identity before local data can be inspected.
    if target.status == "disabled" || native::verify_target(store, target).is_err() {
        return "offline";
    }
    let Ok(id) = orca::runtime_identity(bot) else {
        return "offline";
    };
    let state = inspect_copy(path, &id, &bot.folder, &bot.engine).unwrap_or("invalid");
    if orca::runtime_identity(bot).as_deref().ok() != Some(id.as_str()) {
        return "offline";
    }
    state
}

pub fn runtime_health(store: &SkillStore) -> Result<Vec<RuntimeHealth>> {
    runtime_health_in(store, &dirs::home_dir().context("Home unavailable")?)
}

pub(super) fn runtime_health_in(store: &SkillStore, home: &Path) -> Result<Vec<RuntimeHealth>> {
    let _guard = lock()?;
    let raw = store.get_setting(KEY)?;
    let policy: Policy = serde_json::from_str(raw.as_deref().unwrap_or("{}"))?;
    let skills = store.list_skills()?;
    let targets = store.list_skill_targets_by_tool(TOOL)?;
    // A filtered discovery still checks for duplicate identities and legacy keys,
    // but skips local inventory and never runs the sync or adoption paths.
    let (bots, _) = orca::discover(home, &policy, Some(&policy.native))?;
    let mut rows = Vec::new();
    for (key, rules) in &policy.bots {
        if !policy.native.contains(key) || !valid_bot_key(key) {
            continue;
        }
        let bot = bots.iter().find(|b| b.key == *key);
        let mut assigned = Map::new();
        for skill in skills
            .iter()
            .filter(|s| s.enabled && rules.wants(&s.id, &policy.shared))
        {
            if !valid_name(&skill.name) {
                continue;
            }
            assigned
                .entry(&skill.name)
                .or_insert_with(Vec::new)
                .push(skill);
        }
        for (name, entries) in assigned {
            let skill = entries[0];
            let mut copies = targets
                .iter()
                .filter(|t| t.instance == *key && t.skill_id == skill.id);
            let state = match (entries.len(), bot, copies.next(), copies.next()) {
                (1, Some(bot), Some(target), None) => inspect_target(store, bot, target, name),
                (1, _, _, None) => "offline",
                _ => "invalid",
            };
            rows.push(RuntimeHealth {
                bot_key: key.clone(),
                skill: name.clone(),
                state,
            });
        }
    }
    Ok(rows)
}

fn valid_bot_key(key: &str) -> bool {
    let (value, len) = key
        .strip_prefix("folder_bot_")
        .map_or((key, 64), |id| (id, 32));
    value.len() == len && value.bytes().all(|b| b.is_ascii_hexdigit())
}
