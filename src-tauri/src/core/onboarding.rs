use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use tauri::Emitter;

use super::central_repo::resolve_central_repo_path;
use super::content_hash::hash_dir;
use super::skill_store::SkillStore;
use super::tool_adapters::{
    default_tool_adapters, resolve_default_path_in_home, resolve_detect_path_in_home,
    scan_tool_dir, DetectedSkill,
};

const DISCOVERY_SCAN_CONFIG_SETTING: &str = "discovery_scan_config_v1";
const CLAUDE_PLUGIN_SOURCE_KEY: &str = "claude_plugins";

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct DiscoveryScanConfig {
    #[serde(default)]
    pub disabled_source_keys: Vec<String>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct DiscoveryScanSource {
    pub key: String,
    pub label: String,
    pub path: PathBuf,
    pub enabled: bool,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct DiscoveryScanSettings {
    pub sources: Vec<DiscoveryScanSource>,
    pub disabled_source_keys: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct OnboardingVariant {
    pub tool: String,
    pub name: String,
    pub path: PathBuf,
    pub fingerprint: Option<String>,
    pub is_link: bool,
    pub link_target: Option<PathBuf>,
    pub plugin_name: Option<String>,
    pub plugin_version: Option<String>,
    pub plugin_scope: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct OnboardingGroup {
    pub name: String,
    pub variants: Vec<OnboardingVariant>,
    pub has_conflict: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct OnboardingPlan {
    pub total_tools_scanned: usize,
    pub total_skills_found: usize,
    pub groups: Vec<OnboardingGroup>,
}

/// 扫描进度，推给前端显示「正在扫描 12/55」这类提示。
///
/// 扫描分两段，必须分开报：先逐个工具目录探测（scanning，便宜，一次 stat），
/// 再对发现的每个技能算整目录 SHA256 指纹（hashing，真正耗时的地方）。
/// 只报工具数会让用户以为后半段卡死了。
#[derive(Clone, Debug, Serialize)]
pub struct OnboardingScanProgress {
    /// `scanning`（探测工具目录）或 `hashing`（算技能指纹）
    pub stage: String,
    pub done: usize,
    pub total: usize,
    /// 已经发现的技能数，扫描阶段也会增长
    pub skills_found: usize,
}

/// 前端监听的事件名
pub const ONBOARDING_SCAN_PROGRESS_EVENT: &str = "onboarding-scan-progress";

pub fn build_onboarding_plan<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    store: &SkillStore,
) -> Result<OnboardingPlan> {
    let home =
        dirs::home_dir().ok_or_else(|| anyhow::anyhow!("failed to resolve home directory"))?;
    let central = resolve_central_repo_path(app, store)?;
    let mut managed_targets = store
        .list_all_skill_target_paths()
        .unwrap_or_default()
        .into_iter()
        .map(|(tool, path)| managed_target_key(&tool, Path::new(&path)))
        .collect::<std::collections::HashSet<_>>();
    for skill in store.list_skills().unwrap_or_default() {
        if let Some(source_ref) = skill.source_ref {
            managed_targets.insert(managed_target_key(
                CLAUDE_PLUGIN_TOOL_KEY,
                Path::new(&source_ref),
            ));
        }
    }
    let claude_config_dir = resolve_claude_config_dir(&home);
    let disabled_source_keys = load_discovery_scan_config(store)?
        .disabled_source_keys
        .into_iter()
        .collect::<HashSet<_>>();

    let existing_names = store
        .list_skills()
        .unwrap_or_default()
        .into_iter()
        .map(|s| s.name)
        .collect::<HashSet<_>>();

    // 扫描可能持续几秒（55 个工具目录 + 每个技能的整目录 SHA256），
    // 期间前端只有按钮转圈。把进度事件推出去，用户才知道不是卡死了。
    let report_progress = |p: OnboardingScanProgress| {
        let _ = app.emit(ONBOARDING_SCAN_PROGRESS_EVENT, p);
    };

    let mut plan = build_onboarding_plan_with_claude_dir(
        &home,
        &claude_config_dir,
        Some(&central),
        Some(&managed_targets),
        Some(&existing_names),
        &disabled_source_keys,
        Some(&report_progress),
    )?;

    // 关键过滤：凡是在中心库已经托管的 Skill，或被用户屏蔽忽略的 Skill，绝不再作为未托管技能
    let ignored_names = load_ignored_skills(store)
        .unwrap_or_default()
        .into_iter()
        .map(|s| s.to_lowercase())
        .collect::<HashSet<_>>();

    plan.groups.retain(|g| {
        !existing_names.contains(&g.name) && !ignored_names.contains(&g.name.to_lowercase())
    });
    plan.total_skills_found = plan.groups.len();

    Ok(plan)
}

pub fn get_discovery_scan_settings(store: &SkillStore) -> Result<DiscoveryScanSettings> {
    let home =
        dirs::home_dir().ok_or_else(|| anyhow::anyhow!("failed to resolve home directory"))?;
    let claude_config_dir = resolve_claude_config_dir(&home);
    let config = load_discovery_scan_config(store)?;
    let ignored_tools: HashSet<String> = load_ignored_tools(store)?
        .into_iter()
        .map(|tool| tool.to_lowercase())
        .collect();
    Ok(get_discovery_scan_settings_in_home(
        &home,
        &claude_config_dir,
        config,
        &ignored_tools,
    ))
}

fn get_discovery_scan_settings_in_home(
    home: &Path,
    claude_config_dir: &Path,
    config: DiscoveryScanConfig,
    ignored_tools: &HashSet<String>,
) -> DiscoveryScanSettings {
    let disabled_source_keys = config.disabled_source_keys;
    let disabled = disabled_source_keys.iter().cloned().collect::<HashSet<_>>();
    let mut sources = Vec::<DiscoveryScanSource>::new();
    let mut source_indexes = HashMap::<String, usize>::new();
    // A shared folder (for example .agents/skills) must only be skipped when
    // every tool that owns it is blocked; blocking one of several must not
    // affect the rest.
    let mut source_tools = HashMap::<String, Vec<String>>::new();

    for adapter in default_tool_adapters() {
        let detect_path = resolve_detect_path_in_home(&adapter, home)
            .unwrap_or_else(|_| home.join(adapter.relative_detect_dir));
        if !detect_path.exists() {
            continue;
        }
        let key = tool_scan_source_key(adapter.relative_skills_dir);
        if let Some(index) = source_indexes.get(&key).copied() {
            let source = &mut sources[index];
            source.label.push_str(" / ");
            source.label.push_str(adapter.display_name);
            source_tools
                .entry(key)
                .or_default()
                .push(adapter.id.as_key().to_string());
            continue;
        }
        let dir = resolve_default_path_in_home(&adapter, home)
            .unwrap_or_else(|_| home.join(adapter.relative_skills_dir));
        source_indexes.insert(key.clone(), sources.len());
        source_tools
            .entry(key.clone())
            .or_default()
            .push(adapter.id.as_key().to_string());
        sources.push(DiscoveryScanSource {
            enabled: true,
            key,
            label: adapter.display_name.to_string(),
            path: dir,
        });
    }

    for source in &mut sources {
        let blocked_by_tools = source_tools
            .get(&source.key)
            .map(|tools| {
                !tools.is_empty()
                    && tools
                        .iter()
                        .all(|tool| ignored_tools.contains(tool.as_str()))
            })
            .unwrap_or(false);
        source.enabled = !disabled.contains(&source.key) && !blocked_by_tools;
    }

    let claude_plugins_dir = claude_config_dir.join("plugins");
    if claude_plugins_dir.exists() {
        sources.push(DiscoveryScanSource {
            key: CLAUDE_PLUGIN_SOURCE_KEY.to_string(),
            label: "Claude plugin Skills".to_string(),
            path: claude_plugins_dir,
            enabled: !disabled.contains(CLAUDE_PLUGIN_SOURCE_KEY),
        });
    }

    DiscoveryScanSettings {
        sources,
        disabled_source_keys,
    }
}

pub fn save_discovery_scan_config(
    store: &SkillStore,
    config: DiscoveryScanConfig,
) -> Result<DiscoveryScanConfig> {
    let mut seen = HashSet::new();
    let mut disabled_source_keys = Vec::new();
    for key in config.disabled_source_keys {
        if is_valid_scan_source_key(&key) && seen.insert(key.clone()) {
            disabled_source_keys.push(key);
        }
    }
    let config = DiscoveryScanConfig {
        disabled_source_keys,
    };
    store.set_setting(
        DISCOVERY_SCAN_CONFIG_SETTING,
        &serde_json::to_string(&config)?,
    )?;
    Ok(config)
}

pub(super) fn load_discovery_scan_config(store: &SkillStore) -> Result<DiscoveryScanConfig> {
    let raw = store.get_setting(DISCOVERY_SCAN_CONFIG_SETTING)?;
    Ok(raw
        .as_deref()
        .and_then(|value| serde_json::from_str(value).ok())
        .unwrap_or_default())
}

pub const IGNORED_SKILLS_SETTING: &str = "ignored_skills_v1";

/// Tool-level block list. A key listed here is fully excluded from Skills Hub:
/// discovery skips its skill folder, tool sync refuses new targets and the
/// reconciler leaves its existing targets untouched. Files on disk are never
/// modified. Empty by default, so existing installs behave exactly as before.
pub const IGNORED_TOOLS_SETTING: &str = "ignored_tools_v1";

pub fn load_ignored_tools(store: &SkillStore) -> Result<Vec<String>> {
    let raw = store.get_setting(IGNORED_TOOLS_SETTING)?;
    Ok(raw
        .as_deref()
        .and_then(|value| serde_json::from_str(value).ok())
        .unwrap_or_default())
}

pub fn save_ignored_tools(store: &SkillStore, tools: Vec<String>) -> Result<Vec<String>> {
    let mut seen = HashSet::new();
    let mut normalized = Vec::new();
    for tool in tools {
        let trimmed = tool.trim();
        if trimmed.is_empty() {
            continue;
        }
        if seen.insert(trimmed.to_lowercase()) {
            normalized.push(trimmed.to_string());
        }
    }
    store.set_setting(IGNORED_TOOLS_SETTING, &serde_json::to_string(&normalized)?)?;
    Ok(normalized)
}

pub fn is_tool_ignored(store: &SkillStore, tool_key: &str) -> bool {
    load_ignored_tools(store)
        .map(|tools| tools.iter().any(|tool| tool.eq_ignore_ascii_case(tool_key)))
        .unwrap_or(false)
}

/// Per-Skill exceptions to a blocked tool. Entries use the form
/// `"tool_key/skill_name"`, so blocking a software still lets a single Skill
/// inside it stay managed. Empty by default.
pub const TOOL_SKILL_WHITELIST_SETTING: &str = "tool_skill_whitelist_v1";

pub fn load_tool_skill_whitelist(store: &SkillStore) -> Result<Vec<String>> {
    let raw = store.get_setting(TOOL_SKILL_WHITELIST_SETTING)?;
    Ok(raw
        .as_deref()
        .and_then(|value| serde_json::from_str(value).ok())
        .unwrap_or_default())
}

pub fn save_tool_skill_whitelist(store: &SkillStore, entries: Vec<String>) -> Result<Vec<String>> {
    let mut seen = HashSet::new();
    let mut normalized = Vec::new();
    for entry in entries {
        let trimmed = entry.trim();
        if trimmed.is_empty() || !trimmed.contains('/') {
            continue;
        }
        let lower = trimmed.to_lowercase();
        if seen.insert(lower.clone()) {
            normalized.push(lower);
        }
    }
    store.set_setting(
        TOOL_SKILL_WHITELIST_SETTING,
        &serde_json::to_string(&normalized)?,
    )?;
    Ok(normalized)
}

pub fn whitelist_key(tool_key: &str, skill_name: &str) -> String {
    format!(
        "{}/{}",
        tool_key.trim().to_lowercase(),
        skill_name.trim().to_lowercase()
    )
}

pub fn is_skill_whitelisted(store: &SkillStore, tool_key: &str, skill_name: &str) -> bool {
    let wanted = whitelist_key(tool_key, skill_name);
    load_tool_skill_whitelist(store)
        .map(|entries| {
            entries
                .iter()
                .any(|entry| entry.eq_ignore_ascii_case(&wanted))
        })
        .unwrap_or(false)
}

pub fn load_ignored_skills(store: &SkillStore) -> Result<Vec<String>> {
    let raw = store.get_setting(IGNORED_SKILLS_SETTING)?;
    Ok(raw
        .as_deref()
        .and_then(|val| serde_json::from_str(val).ok())
        .unwrap_or_default())
}

pub fn add_ignored_skill(store: &SkillStore, name: &str) -> Result<()> {
    let mut current = load_ignored_skills(store)?;
    if !current.iter().any(|s| s.eq_ignore_ascii_case(name)) {
        current.push(name.to_string());
        store.set_setting(IGNORED_SKILLS_SETTING, &serde_json::to_string(&current)?)?;
    }
    Ok(())
}

pub fn remove_ignored_skill(store: &SkillStore, name: &str) -> Result<()> {
    let mut current = load_ignored_skills(store)?;
    current.retain(|s| !s.eq_ignore_ascii_case(name));
    store.set_setting(IGNORED_SKILLS_SETTING, &serde_json::to_string(&current)?)?;
    Ok(())
}

pub(super) fn tool_scan_source_key(relative_skills_dir: &str) -> String {
    format!(
        "tool_dir:{}",
        relative_skills_dir.replace(std::path::MAIN_SEPARATOR, "/")
    )
}

fn is_valid_scan_source_key(key: &str) -> bool {
    key == CLAUDE_PLUGIN_SOURCE_KEY
        || default_tool_adapters()
            .iter()
            .any(|adapter| tool_scan_source_key(adapter.relative_skills_dir) == key)
}

#[cfg(test)]
fn build_onboarding_plan_in_home(
    home: &Path,
    exclude_root: Option<&Path>,
    exclude_managed_targets: Option<&std::collections::HashSet<String>>,
) -> Result<OnboardingPlan> {
    build_onboarding_plan_with_claude_dir(
        home,
        &home.join(".claude"),
        exclude_root,
        exclude_managed_targets,
        None,
        &HashSet::new(),
        None,
    )
}

pub(crate) fn build_onboarding_plan_with_claude_dir(
    home: &Path,
    claude_config_dir: &Path,
    exclude_root: Option<&Path>,
    exclude_managed_targets: Option<&std::collections::HashSet<String>>,
    exclude_managed_skill_names: Option<&std::collections::HashSet<String>>,
    disabled_source_keys: &HashSet<String>,
    progress: Option<&dyn Fn(OnboardingScanProgress)>,
) -> Result<OnboardingPlan> {
    let adapters = default_tool_adapters();
    let total_adapters = adapters.len();
    let mut all_detected: Vec<DetectedSkill> = Vec::new();
    let mut scanned = 0usize;
    let mut scanned_claude = false;

    for (index, adapter) in adapters.iter().enumerate() {
        // 每个适配器都报一次进度，包括没装而跳过的——否则分母不动，
        // 用户看到的就是「一直停在 3/55」。
        if let Some(report) = progress {
            report(OnboardingScanProgress {
                stage: "scanning".to_string(),
                done: index,
                total: total_adapters,
                skills_found: all_detected.len(),
            });
        }
        let detect_path = resolve_detect_path_in_home(adapter, home)
            .unwrap_or_else(|_| home.join(adapter.relative_detect_dir));
        if !detect_path.exists() {
            continue;
        }
        if disabled_source_keys.contains(&tool_scan_source_key(adapter.relative_skills_dir)) {
            continue;
        }
        scanned += 1;
        if adapter.id.as_key() == "claude_code" {
            scanned_claude = true;
        }
        let dir = resolve_default_path_in_home(adapter, home)
            .unwrap_or_else(|_| home.join(adapter.relative_skills_dir));
        let detected = scan_tool_dir(adapter, &dir)?;
        all_detected.extend(filter_detected(
            detected,
            exclude_root,
            exclude_managed_targets,
            exclude_managed_skill_names,
        ));
    }

    if let Some(report) = progress {
        report(OnboardingScanProgress {
            stage: "scanning".to_string(),
            done: total_adapters,
            total: total_adapters,
            skills_found: all_detected.len(),
        });
    }

    let hash_total = all_detected.len();
    let mut grouped: HashMap<String, Vec<OnboardingVariant>> = HashMap::new();
    for (index, skill) in all_detected.iter().enumerate() {
        if let Some(report) = progress {
            report(OnboardingScanProgress {
                stage: "hashing".to_string(),
                done: index,
                total: hash_total,
                skills_found: hash_total,
            });
        }
        let fingerprint = hash_dir(&skill.path).ok();
        let entry = grouped.entry(skill.name.clone()).or_default();
        entry.push(OnboardingVariant {
            tool: skill.tool.as_key().to_string(),
            name: skill.name.clone(),
            path: skill.path.clone(),
            fingerprint,
            is_link: skill.is_link,
            link_target: skill.link_target.clone(),
            plugin_name: None,
            plugin_version: None,
            plugin_scope: None,
        });
    }

    let mut seen_source_paths = all_detected
        .iter()
        .filter_map(|skill| fs::canonicalize(&skill.path).ok())
        .collect::<HashSet<_>>();
    let plugin_variants = if disabled_source_keys.contains(CLAUDE_PLUGIN_SOURCE_KEY) {
        Vec::new()
    } else {
        discover_claude_plugin_skills(claude_config_dir)
    }
    .into_iter()
    .filter(|variant| {
        let canonical_path =
            fs::canonicalize(&variant.path).unwrap_or_else(|_| variant.path.clone());
        if !seen_source_paths.insert(canonical_path) {
            return false;
        }
        if let Some(exclude_root) = exclude_root {
            if is_under(&variant.path, exclude_root) {
                return false;
            }
        }
        if let Some(exclude) = exclude_managed_targets {
            if exclude.contains(&managed_target_key(&variant.tool, &variant.path)) {
                return false;
            }
        }
        true
    })
    .collect::<Vec<_>>();
    if !plugin_variants.is_empty() && !scanned_claude {
        scanned += 1;
    }
    let plugin_skill_count = plugin_variants.len();
    for variant in plugin_variants {
        grouped
            .entry(variant.name.clone())
            .or_default()
            .push(variant);
    }

    let groups: Vec<OnboardingGroup> = grouped
        .into_iter()
        .map(|(name, variants)| {
            let mut uniq = variants
                .iter()
                .filter_map(|v| v.fingerprint.as_ref())
                .collect::<std::collections::HashSet<_>>()
                .len();
            if uniq == 0 {
                uniq = 1;
            }
            OnboardingGroup {
                name,
                has_conflict: uniq > 1,
                variants,
            }
        })
        .collect();

    Ok(OnboardingPlan {
        total_tools_scanned: scanned,
        total_skills_found: all_detected.len() + plugin_skill_count,
        groups,
    })
}

const CLAUDE_PLUGIN_TOOL_KEY: &str = "claude_code_plugin";

#[derive(Debug, Deserialize)]
struct ClaudePluginRegistry {
    #[serde(default)]
    plugins: HashMap<String, Vec<ClaudePluginInstall>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClaudePluginInstall {
    #[serde(default)]
    scope: String,
    install_path: Option<PathBuf>,
    version: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ClaudePluginManifest {
    skills: Option<ClaudePluginSkillPaths>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum ClaudePluginSkillPaths {
    One(String),
    Many(Vec<String>),
}

impl ClaudePluginSkillPaths {
    fn paths(self) -> Vec<String> {
        match self {
            Self::One(path) => vec![path],
            Self::Many(paths) => paths,
        }
    }
}

fn resolve_claude_config_dir(home: &Path) -> PathBuf {
    let Some(value) = std::env::var_os("CLAUDE_CONFIG_DIR") else {
        return home.join(".claude");
    };
    let path = PathBuf::from(value);
    if let Ok(relative) = path.strip_prefix("~") {
        return home.join(relative);
    }
    path
}

fn discover_claude_plugin_skills(claude_config_dir: &Path) -> Vec<OnboardingVariant> {
    let registry_path = claude_config_dir.join("plugins/installed_plugins.json");
    let Ok(content) = fs::read_to_string(&registry_path) else {
        return Vec::new();
    };
    let registry: ClaudePluginRegistry = match serde_json::from_str(&content) {
        Ok(registry) => registry,
        Err(err) => {
            log::warn!(
                "[onboarding] failed to parse Claude plugin registry {:?}: {}",
                registry_path,
                err
            );
            return Vec::new();
        }
    };

    let mut variants = Vec::new();
    let mut seen_paths = HashSet::new();
    for (plugin_name, installs) in registry.plugins {
        for install in installs {
            if install.scope != "user" {
                continue;
            }
            let Some(install_path) = install.install_path else {
                continue;
            };
            let Ok(plugin_root) = fs::canonicalize(install_path) else {
                continue;
            };
            if !plugin_root.is_dir() {
                continue;
            }

            let mut candidates = Vec::new();
            add_skill_dir_candidate(&plugin_root, &plugin_root, &mut candidates);
            add_child_skill_candidates(&plugin_root.join("skills"), &plugin_root, &mut candidates);
            for declared_path in read_declared_plugin_skill_paths(&plugin_root) {
                add_declared_skill_candidates(
                    &plugin_root.join(declared_path),
                    &plugin_root,
                    &mut candidates,
                );
            }

            for candidate in candidates {
                let Ok(canonical_path) = fs::canonicalize(&candidate) else {
                    continue;
                };
                if !seen_paths.insert(canonical_path.clone()) {
                    continue;
                }
                let name = if canonical_path == plugin_root {
                    plugin_name
                        .split_once('@')
                        .map_or_else(|| plugin_name.clone(), |(name, _)| name.to_string())
                } else {
                    let Some(name) = canonical_path
                        .file_name()
                        .map(|value| value.to_string_lossy().to_string())
                    else {
                        continue;
                    };
                    name
                };
                variants.push(OnboardingVariant {
                    tool: CLAUDE_PLUGIN_TOOL_KEY.to_string(),
                    name,
                    fingerprint: hash_dir(&canonical_path).ok(),
                    path: canonical_path,
                    is_link: false,
                    link_target: None,
                    plugin_name: Some(plugin_name.clone()),
                    plugin_version: install.version.clone(),
                    plugin_scope: Some(install.scope.clone()),
                });
            }
        }
    }
    variants
}

fn read_declared_plugin_skill_paths(plugin_root: &Path) -> Vec<String> {
    let path = plugin_root.join(".claude-plugin/plugin.json");
    let Ok(content) = fs::read_to_string(path) else {
        return Vec::new();
    };
    serde_json::from_str::<ClaudePluginManifest>(&content)
        .ok()
        .and_then(|manifest| manifest.skills)
        .map(ClaudePluginSkillPaths::paths)
        .unwrap_or_default()
}

fn add_declared_skill_candidates(path: &Path, plugin_root: &Path, out: &mut Vec<PathBuf>) {
    if path.file_name().is_some_and(|name| name == "SKILL.md") {
        if let Some(parent) = path.parent() {
            add_skill_dir_candidate(parent, plugin_root, out);
        }
        return;
    }
    if add_skill_dir_candidate(path, plugin_root, out) {
        return;
    }
    add_child_skill_candidates(path, plugin_root, out);
}

fn add_child_skill_candidates(path: &Path, plugin_root: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(path) else {
        return;
    };
    for entry in entries.flatten() {
        add_skill_dir_candidate(&entry.path(), plugin_root, out);
    }
}

fn add_skill_dir_candidate(path: &Path, plugin_root: &Path, out: &mut Vec<PathBuf>) -> bool {
    let Ok(canonical_root) = fs::canonicalize(plugin_root) else {
        return false;
    };
    let Ok(canonical_path) = fs::canonicalize(path) else {
        return false;
    };
    if !canonical_path.starts_with(canonical_root)
        || !canonical_path.is_dir()
        || !canonical_path.join("SKILL.md").is_file()
    {
        return false;
    }
    out.push(path.to_path_buf());
    true
}

fn filter_detected(
    detected: Vec<DetectedSkill>,
    exclude_root: Option<&Path>,
    exclude_managed_targets: Option<&std::collections::HashSet<String>>,
    exclude_managed_names: Option<&std::collections::HashSet<String>>,
) -> Vec<DetectedSkill> {
    if exclude_root.is_none()
        && exclude_managed_targets.is_none()
        && exclude_managed_names.is_none()
    {
        return detected;
    }
    detected
        .into_iter()
        .filter(|skill| {
            if let Some(names) = exclude_managed_names {
                if names.contains(&skill.name) {
                    return false;
                }
            }
            if let Some(exclude_root) = exclude_root {
                if is_under(&skill.path, exclude_root) {
                    return false;
                }
                if let Some(target) = &skill.link_target {
                    if is_under(target, exclude_root) {
                        return false;
                    }
                }
            }
            if let Some(exclude) = exclude_managed_targets {
                if exclude.contains(&managed_target_key(skill.tool.as_key(), &skill.path)) {
                    return false;
                }
            }
            true
        })
        .collect()
}

fn is_under(path: &Path, base: &Path) -> bool {
    path.starts_with(base)
}

fn managed_target_key(tool: &str, path: &Path) -> String {
    let tool = tool.to_ascii_lowercase();
    let normalized = normalize_path_for_key(path);
    format!("{tool}\n{normalized}")
}

fn normalize_path_for_key(path: &Path) -> String {
    let normalized: PathBuf = path.components().collect();
    let s = normalized.to_string_lossy().to_string();
    #[cfg(windows)]
    {
        s.to_lowercase()
    }
    #[cfg(not(windows))]
    {
        s
    }
}

// Automatic discovery is deliberately separate from import. Never hash entire
// tool trees, follow junctions or mutate the managed library on a file event.
pub(crate) fn live_roots(store: &SkillStore) -> Result<Vec<(String, PathBuf)>> {
    use super::tool_adapters::{
        discover_root_instances, instance_accepts_sync, is_builtin_tool_enabled, load_tool_config,
        resolve_default_path,
    };
    let config = load_tool_config(store)?;
    let disabled = load_discovery_scan_config(store)?.disabled_source_keys;
    let ignored = load_ignored_tools(store)?;
    let mut roots = Vec::new();
    let mut seen = HashSet::new();
    for adapter in default_tool_adapters() {
        let tool = adapter.id.as_key().to_string();
        if !is_builtin_tool_enabled(&config, &tool)
            || ignored.contains(&tool)
            || disabled.contains(&tool_scan_source_key(adapter.relative_skills_dir))
        {
            continue;
        }
        let paths: Vec<PathBuf> = if adapter.instance_rule.is_some() {
            discover_root_instances(&adapter)
                .into_iter()
                .filter(|i| i.exists && instance_accepts_sync(&i.account))
                .map(|i| i.path.into())
                .collect()
        } else {
            resolve_default_path(&adapter).into_iter().collect()
        };
        for path in paths {
            if path.is_absolute()
                && path.is_dir()
                && seen.insert(path.clone())
                && !super::tool_adapters::detect_link(&path).0
            {
                roots.push((tool.clone(), path));
            }
        }
    }
    Ok(roots)
}

pub(crate) fn local_candidates(
    store: &SkillStore,
    roots: &[(String, PathBuf)],
) -> Result<OnboardingPlan> {
    let mut excluded: HashSet<_> = load_ignored_skills(store)?
        .into_iter()
        .map(|s| s.to_lowercase())
        .collect();
    excluded.extend(
        store
            .list_skills()?
            .into_iter()
            .map(|s| s.name.to_lowercase()),
    );
    let managed: HashSet<_> = store
        .list_all_skill_target_paths()?
        .into_iter()
        .map(|(_, p)| PathBuf::from(p))
        .collect();
    let mut grouped = std::collections::BTreeMap::<String, OnboardingGroup>::new();
    for (tool, root) in roots {
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with(['.', '_']) || excluded.contains(&name.to_lowercase()) {
                continue;
            }
            let path = entry.path();
            if managed.contains(&path)
                || !entry.file_type().is_ok_and(|t| t.is_dir())
                || super::tool_adapters::detect_link(&path).0
                || !fs::symlink_metadata(path.join("SKILL.md")).is_ok_and(|m| m.is_file())
            {
                continue;
            }
            let group = grouped
                .entry(name.to_lowercase())
                .or_insert_with(|| OnboardingGroup {
                    name: name.clone(),
                    variants: vec![],
                    has_conflict: false,
                });
            group.has_conflict = !group.variants.is_empty();
            group.variants.push(OnboardingVariant {
                tool: tool.clone(),
                name,
                path,
                fingerprint: None,
                is_link: false,
                link_target: None,
                plugin_name: None,
                plugin_version: None,
                plugin_scope: None,
            });
        }
    }
    Ok(OnboardingPlan {
        total_tools_scanned: roots.len(),
        total_skills_found: grouped.len(),
        groups: grouped.into_values().collect(),
    })
}

#[test]
fn discovery_only_lists_new_real_skill_directories() {
    let tmp = tempfile::tempdir().unwrap();
    let store = SkillStore::new(tmp.path().join("test.db"));
    store.ensure_schema().unwrap();
    let roots = vec![
        ("codex".to_string(), tmp.path().join("a")),
        ("zcode".to_string(), tmp.path().join("b")),
    ];
    add_ignored_skill(&store, "ignored").unwrap();
    for (_, root) in &roots {
        for name in ["ignored", "_shared", ".system", "sample", "partial"] {
            let dir = root.join(name);
            fs::create_dir_all(&dir).unwrap();
            if name != "partial" {
                fs::write(dir.join("SKILL.md"), "demo").unwrap();
            }
        }
    }
    let plan = local_candidates(&store, &roots).unwrap();
    assert_eq!(plan.total_skills_found, 1);
    assert_eq!(plan.groups[0].name, "sample");
    assert!(plan.groups[0].has_conflict);
    assert!(plan.groups[0]
        .variants
        .iter()
        .all(|v| v.fingerprint.is_none()));
    assert!(store.list_skills().unwrap().is_empty());
}

#[cfg(test)]
#[path = "tests/onboarding.rs"]
mod tests;
