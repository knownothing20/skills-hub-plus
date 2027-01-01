//! Read-only inventory. Only inspect immediate Skill directories and bounded
//! SKILL.md files. Compare entries only on name collisions. Never walk payloads.
use super::{
    bot_sync, central_repo, installer,
    managed_folders::{self, Kind},
    onboarding, safe_fs, skill_metadata,
    skill_store::SkillStore,
    tool_adapters::{self, ToolAdapter},
};
use anyhow::{Context, Result};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fs,
    io::Read,
    path::{Component, Path, PathBuf},
};

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalSkill {
    pub name: String,
    pub description: Option<String>,
    pub version: Option<String>,
    pub path: PathBuf,
    pub kind: String,
    pub tool: String,
    pub app: String,
    pub owner: String,
    pub key: String,
    pub identity: String,
    #[serde(skip)]
    pub(super) user_id: String,
    pub conflict: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comparison: Option<&'static str>,
}

#[derive(Default)]
pub struct WatchRoots {
    pub recursive: Vec<PathBuf>,
    pub anchors: Vec<PathBuf>,
    pub expected: BTreeSet<PathBuf>,
    pub bot_base: Option<PathBuf>,
    pub profile_bases: BTreeSet<PathBuf>,
}

pub(crate) fn profile_folder(name: &str) -> bool {
    tool_adapters::InstanceRule::is_instance_dir(name)
}

struct Source {
    root: PathBuf,
    kind: &'static str,
    tool: String,
    app: String,
    owner: String,
    key: String,
    user_id: String,
    profile_base: Option<PathBuf>,
    conflict: bool,
}

impl Source {
    fn tool(root: PathBuf, tool: &str, app: &str) -> Self {
        Self {
            root,
            kind: "tool",
            tool: tool.into(),
            app: app.into(),
            owner: String::new(),
            key: String::new(),
            user_id: String::new(),
            profile_base: None,
            conflict: false,
        }
    }

    // Do not read account configuration for watches or empty profiles.
    fn read_identity(&mut self) {
        let Some(base) = self.profile_base.take() else {
            return;
        };
        let profile = base.join(&self.key);
        if !plain_directory(&profile) || !regular_file(&profile.join("Preferences")) {
            return;
        }
        let account = tool_adapters::read_account_identity(&base, &self.key, &HashMap::new());
        if !account.display_name.trim().is_empty() {
            self.owner = account.display_name;
        }
        self.user_id = account.user_id;
    }
}

fn path_key(path: &Path) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(
            path.to_string_lossy()
                .replace('/', "\\")
                .trim_start_matches(r"\\?\")
                .trim_end_matches('\\')
                .to_lowercase(),
        )
    } else {
        path.to_owned()
    }
}

fn redirected(meta: &fs::Metadata) -> bool {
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

fn regular_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file() && !redirected(&meta))
}

// Check from the volume down to avoid traversing a redirected parent.
pub(super) fn plain_directory(path: &Path) -> bool {
    if !path.is_absolute() {
        return false;
    }
    let mut current = PathBuf::new();
    for part in path.components() {
        if matches!(part, Component::ParentDir) {
            return false;
        }
        current.push(part);
        if current.is_absolute()
            && !fs::symlink_metadata(&current).is_ok_and(|m| m.is_dir() && !redirected(&m))
        {
            return false;
        }
    }
    true
}

fn skill_name(path: &Path) -> Option<&str> {
    let name = path.file_name()?.to_str()?;
    (!name.starts_with('_') && safe_fs::validate_skill_name(name).is_ok()).then_some(name)
}

pub(super) fn plain_skill_dirs(root: &Path) -> Vec<PathBuf> {
    matching_dirs(root, None)
}

fn wanted(path: &Path, only: Option<&BTreeSet<String>>) -> bool {
    skill_name(path).is_some_and(|name| only.is_none_or(|set| set.contains(&name.to_lowercase())))
}

fn matching_dirs(root: &Path, only: Option<&BTreeSet<String>>) -> Vec<PathBuf> {
    if !plain_directory(root) {
        return Vec::new();
    }
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            wanted(path, only)
                && fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && !redirected(&m))
                && regular_file(&path.join("SKILL.md"))
        })
        .collect()
}

struct Discovery {
    sources: Vec<Source>,
    anchors: BTreeSet<PathBuf>,
    blocked: HashSet<String>,
    ignored: HashSet<String>,
    central: PathBuf,
}

impl Discovery {
    fn load(store: &SkillStore, home: &Path) -> Result<Self> {
        let config = tool_adapters::load_tool_config(store)?;
        let disabled = onboarding::load_discovery_scan_config(store)?.disabled_source_keys;
        let central = store
            .get_setting("central_repo_path")?
            .filter(|s| !s.trim().is_empty())
            .map(|s| PathBuf::from(s.trim()))
            .unwrap_or_else(central_repo::app_install_skills_dir);
        let mut discovery = Self {
            sources: Vec::new(),
            anchors: BTreeSet::new(),
            blocked: onboarding::load_ignored_tools(store)?
                .into_iter()
                .map(|s| s.to_lowercase())
                .collect(),
            ignored: onboarding::load_ignored_skills(store)?
                .into_iter()
                .map(|s| s.to_lowercase())
                .collect(),
            central: path_key(&central),
        };
        for adapter in tool_adapters::default_tool_adapters() {
            let tool = adapter.id.as_key();
            if !tool_adapters::is_builtin_tool_enabled(&config, tool)
                || discovery.blocked.contains(tool)
                || disabled.contains(&onboarding::tool_scan_source_key(
                    adapter.relative_skills_dir,
                ))
            {
                continue;
            }
            discovery.add_adapter(&adapter, home);
        }
        for custom in config.custom_tools {
            if custom.enabled && !discovery.blocked.contains(&custom.key.to_lowercase()) {
                let Ok(root) = tool_adapters::expand_custom_tool_path(&custom.skills_dir) else {
                    continue;
                };
                discovery
                    .sources
                    .push(Source::tool(root, &custom.key, &custom.label));
            }
        }
        for folder in managed_folders::load(store)? {
            if discovery.blocked.contains(&folder.key.to_lowercase())
                || discovery.blocked.contains(&folder.provider.to_lowercase())
                || folder.check().is_err()
            {
                continue;
            }
            let mut source = Source::tool(folder.root, &folder.key, &folder.provider);
            source.owner = folder.name;
            if folder.kind == Kind::Account {
                source.kind = "account";
                source.user_id = folder.key;
            } else {
                source.kind = "bot";
                source.tool = folder.provider;
                source.key = folder.key;
            }
            discovery.sources.push(source);
        }
        // Multiple installed tools can use the same directory. The adoption
        // contract requires an unambiguous owner, even for a unique Skill name.
        let mut counts = HashMap::new();
        for source in &discovery.sources {
            if source.kind == "tool" {
                *counts.entry(path_key(&source.root)).or_insert(0usize) += 1;
            }
        }
        for source in &mut discovery.sources {
            source.conflict = counts.get(&path_key(&source.root)).is_some_and(|n| *n > 1);
        }
        Ok(discovery)
    }

    fn add_adapter(&mut self, adapter: &ToolAdapter, home: &Path) {
        let tool = adapter.id.as_key();
        #[cfg(windows)]
        if let (Some(rule), Some(local)) = (adapter.instance_rule, dirs::data_local_dir()) {
            let base = local.join(rule.base_relative);
            if plain_directory(&base) {
                self.anchors.insert(base.clone());
                let mut found = false;
                if let Ok(entries) = fs::read_dir(&base) {
                    for entry in entries.flatten() {
                        let label = entry.file_name();
                        let Some(label) = label.to_str() else {
                            continue;
                        };
                        if !tool_adapters::InstanceRule::is_instance_dir(label)
                            || !plain_directory(&entry.path())
                        {
                            continue;
                        }
                        let root = entry.path().join(rule.skills_suffix);
                        let mut source = Source::tool(root, tool, adapter.display_name);
                        source.kind = "account";
                        source.key = label.into();
                        source.owner = label.into();
                        source.profile_base = Some(base.clone());
                        self.sources.push(source);
                        found = true;
                    }
                }
                if found {
                    return;
                }
            }
        }
        let Ok(detect) = tool_adapters::resolve_detect_path_in_home(adapter, home) else {
            return;
        };
        if !plain_directory(&detect) {
            return;
        }
        if let Ok(root) = tool_adapters::resolve_default_path_in_home(adapter, home) {
            let mut source = Source::tool(root, tool, adapter.display_name);
            if adapter.instance_rule.is_some() {
                source.kind = "account";
            }
            self.sources.push(source);
        }
    }

    fn allows(&self, source: &Source) -> bool {
        let root = path_key(&source.root);
        root.parent().is_some()
            && !root.starts_with(&self.central)
            && !self.central.starts_with(&root)
            && !root.ends_with(path_key(Path::new(
                "Application Support/com.tauri.dev/skills",
            )))
            && !self.blocked.contains(&source.tool.to_lowercase())
            && !self.blocked.contains(&source.key.to_lowercase())
            && !(source.kind == "bot" && self.blocked.contains(bot_sync::TOOL))
    }
}

pub fn watch_roots(store: &SkillStore) -> Result<WatchRoots> {
    let home = dirs::home_dir().context("Missing home directory")?;
    let mut discovery = Discovery::load(store, &home)?;
    let mut watches = WatchRoots {
        profile_bases: discovery.anchors.clone(),
        ..Default::default()
    };
    let mut roots: Vec<_> = discovery
        .sources
        .iter()
        .filter(|source| discovery.allows(source))
        .map(|source| source.root.clone())
        .collect();
    if !discovery.blocked.contains("orca") && !discovery.blocked.contains(bot_sync::TOOL) {
        let bots = home.join(".orca/bots");
        if let Some(anchor) = bots.ancestors().find(|p| plain_directory(p)) {
            if anchor.starts_with(&home) && anchor != home {
                discovery.anchors.insert(anchor.to_owned());
                watches.expected.insert(bots.clone());
                watches.bot_base = Some(bots.clone());
            }
        }
        if plain_directory(&bots) {
            roots.extend(bot_sync::watch_bot_roots(&home));
        }
    }
    let mut recursive = BTreeSet::new();
    for root in roots {
        if root != home && !home.starts_with(&root) && plain_directory(&root) {
            recursive.insert(root.clone());
        }
        if let Some(parent) = root.ancestors().skip(1).find(|p| plain_directory(p)) {
            if parent != home && parent.parent().is_some() {
                // If a suffix is missing, observe just its first missing
                // component. Rebuild the chain as directories appear.
                if let Ok(rel) = root.strip_prefix(parent) {
                    if let Some(child) = rel.components().next() {
                        watches.expected.insert(parent.join(child));
                    }
                }
                discovery.anchors.insert(parent.to_owned());
            }
        }
    }
    watches.recursive = recursive.into_iter().collect();
    watches.anchors = discovery.anchors.into_iter().collect();
    Ok(watches)
}

pub fn list(store: &SkillStore) -> Result<Vec<LocalSkill>> {
    scan(store, None)
}

/// Re-discover the source instead of trusting a client-supplied filesystem path.
pub fn resolve(store: &SkillStore, path: &Path) -> Result<LocalSkill> {
    scan(store, Some(path))?
        .into_iter()
        .next()
        .context("LOCAL_SOURCE_CHANGED")
}

fn scan(store: &SkillStore, requested: Option<&Path>) -> Result<Vec<LocalSkill>> {
    let home = dirs::home_dir().context("Missing home directory")?;
    scan_at(store, &home, requested)
}

pub(super) fn scan_at(
    store: &SkillStore,
    home: &Path,
    requested: Option<&Path>,
) -> Result<Vec<LocalSkill>> {
    let discovery = Discovery::load(store, home)?;
    scan_sources(store, home, discovery, requested)
}

fn scan_sources(
    store: &SkillStore,
    home: &Path,
    discovery: Discovery,
    requested: Option<&Path>,
) -> Result<Vec<LocalSkill>> {
    let (mut result, names) = collect_sources(store, home, discovery, Scan::Inventory)?;
    finish(&mut result, names, requested);
    // Read-only diagnostics never affect adoption eligibility or the write path.
    if requested.is_none() && result.iter().any(|row| row.conflict) {
        let mut groups: HashMap<String, Vec<PathBuf>> = HashMap::new();
        for row in result.iter().filter(|r| r.conflict) {
            groups
                .entry(row.name.to_lowercase())
                .or_default()
                .push(row.path.clone());
        }
        for skill in store.list_skills()? {
            if let Some(paths) = groups.get_mut(&skill.name.to_lowercase()) {
                paths.push(PathBuf::from(skill.central_path));
            }
        }
        let comparisons: HashMap<_, _> = groups
            .into_iter()
            .filter(|(_, paths)| paths.len() > 1)
            .map(|(name, paths)| (name, compare_entries(&paths)))
            .collect();
        for row in &mut result {
            row.comparison = comparisons.get(&row.name.to_lowercase()).copied();
        }
    }
    Ok(result)
}

// Keep ambiguous ownership separate from name collisions. Only automatic
// adoption can resolve a collision by verifying the entire public payload.
pub(super) fn candidates_at(
    store: &SkillStore,
    home: &Path,
    only: Option<&BTreeSet<String>>,
) -> Result<Vec<LocalSkill>> {
    Ok(collect_sources(
        store,
        home,
        Discovery::load(store, home)?,
        Scan::Adoption(only),
    )?
    .0)
}

#[derive(Clone, Copy)]
enum Scan<'a> {
    Inventory,
    Adoption(Option<&'a BTreeSet<String>>),
}

fn collect_sources(
    store: &SkillStore,
    home: &Path,
    mut discovery: Discovery,
    scan: Scan<'_>,
) -> Result<(Vec<LocalSkill>, HashMap<String, usize>)> {
    let only = match scan {
        Scan::Inventory => None,
        Scan::Adoption(names) => names,
    };
    let mut registered: HashSet<_> = store
        .list_all_skill_target_paths()?
        .into_iter()
        .map(|(_, path)| path_key(Path::new(&path)))
        .collect();
    let mut names = HashMap::new();
    for skill in store.list_skills()? {
        names.insert(skill.name.to_lowercase(), 1usize);
        registered.insert(path_key(Path::new(&skill.central_path)));
        if let Some(path) = skill.source_ref {
            registered.insert(path_key(Path::new(&path)));
        }
    }
    let mut result = Vec::new();
    // Prefer the verified Bot identity when a custom tool points at the same root.
    if !discovery.blocked.contains(bot_sync::TOOL) && plain_directory(home) {
        for bot in bot_sync::inventory_bots(store, home)? {
            let can_adopt = bot_sync::can_adopt_inventory(&bot);
            let mut source = Source::tool(bot.root, &bot.provider, &bot.provider);
            source.conflict = !can_adopt;
            source.kind = "bot";
            source.owner = bot.name;
            source.key = bot.key;
            if discovery.allows(&source) {
                collect(
                    &discovery,
                    scan,
                    &mut source,
                    bot.local.into_values().filter(|path| wanted(path, only)),
                    &mut registered,
                    &mut result,
                );
            }
        }
    }
    for mut source in std::mem::take(&mut discovery.sources) {
        if source.kind == "bot" || !discovery.allows(&source) {
            continue;
        }
        // A shared folder has multiple readers and no unique implicit owner.
        if crate::core::shared_dirs::shared_dir_containing(home, &source.root).is_some() {
            if matches!(scan, Scan::Adoption(_)) {
                continue;
            }
            source.conflict = true;
        }
        let paths = matching_dirs(&source.root, only);
        collect(
            &discovery,
            scan,
            &mut source,
            paths,
            &mut registered,
            &mut result,
        );
    }
    Ok((result, names))
}

fn collect(
    discovery: &Discovery,
    scan: Scan<'_>,
    source: &mut Source,
    paths: impl IntoIterator<Item = PathBuf>,
    registered: &mut HashSet<PathBuf>,
    result: &mut Vec<LocalSkill>,
) {
    for path in paths {
        let Some(name) = skill_name(&path) else {
            continue;
        };
        if discovery.ignored.contains(&name.to_lowercase())
            || !plain_directory(&path)
            || !regular_file(&path.join("SKILL.md"))
            || !registered.insert(path_key(&path))
        {
            continue;
        }
        // Reserve the path before filtering so a custom tool alias cannot
        // reintroduce an engine copy as an automatic assignment.
        let engine_copy = source.kind == "bot" && path.parent() != Some(source.root.as_path());
        if engine_copy && matches!(scan, Scan::Adoption(_)) {
            continue;
        }
        source.read_identity();
        let identity = if source.user_id.trim().is_empty() {
            String::new()
        } else {
            format!("{:x}", Sha256::digest(source.user_id.as_bytes()))
        };
        result.push(LocalSkill {
            name: name.to_owned(),
            description: None,
            version: None,
            kind: source.kind.into(),
            tool: source.tool.clone(),
            app: source.app.clone(),
            owner: source.owner.clone(),
            key: source.key.clone(),
            identity,
            user_id: source.user_id.clone(),
            comparison: None,
            conflict: source.conflict
                || engine_copy
                || (source.kind == "bot" && !bot_sync::can_adopt_bot_name(name)),
            path,
        });
    }
}

fn finish(
    result: &mut Vec<LocalSkill>,
    mut names: HashMap<String, usize>,
    requested: Option<&Path>,
) {
    for row in result.iter() {
        *names.entry(row.name.to_lowercase()).or_default() += 1;
    }
    if let Some(path) = requested {
        result.retain(|row| row.path == path);
    }
    for row in result.iter_mut() {
        row.conflict |= names[&row.name.to_lowercase()] > 1;
        let Some(text) = header(&row.path) else {
            continue;
        };
        row.description = installer::parse_skill_frontmatter(&text)
            .ok()
            .and_then(|(_, d)| d);
        row.version = skill_metadata::version_from_frontmatter(&text);
    }
    result.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.path.cmp(&b.path)));
}

// Bound the cheap collision prefilter as well as the inventory preview.
pub(super) fn entry_bytes(path: &Path) -> Result<Vec<u8>> {
    let file = path.join("SKILL.md");
    anyhow::ensure!(
        plain_directory(path) && regular_file(&file),
        "INVALID_ENTRY"
    );
    let mut bytes = Vec::new();
    fs::File::open(file)?
        .take(super::peer_sync::MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    anyhow::ensure!(
        bytes.len() as u64 <= super::peer_sync::MAX_FILE_BYTES,
        "OVERSIZED_ENTRY"
    );
    Ok(bytes)
}

// Only classify the public entry, never infer a complete Skill match or a runtime load.
pub(crate) fn compare_entries(paths: &[PathBuf]) -> &'static str {
    const LIMIT: u64 = 512 * 1024;
    if paths.len() > 64 {
        return "unverified";
    }
    let mut versions = HashSet::new();
    let mut hashes = HashSet::new();
    let mut unique = Vec::new();
    for path in paths {
        let Some(file) = open_entry(path) else {
            return "unverified";
        };
        let Ok(handle) = file.try_clone().and_then(same_file::Handle::from_file) else {
            return "unverified";
        };
        if unique.contains(&handle) {
            continue;
        }
        let mut bytes = Vec::new();
        if file.take(LIMIT + 1).read_to_end(&mut bytes).is_err()
            || bytes.len() as u64 > LIMIT
            || bytes.is_empty()
        {
            return "unverified";
        }
        unique.push(handle);
        let Ok(text) = std::str::from_utf8(&bytes) else {
            return "unverified";
        };
        let text = text.trim_start_matches('\u{feff}').replace("\r\n", "\n");
        versions.insert(skill_metadata::version_from_frontmatter(&text));
        hashes.insert(Sha256::digest(text.as_bytes()));
    }
    if unique.len() < 2 {
        "alias"
    } else if hashes.len() == 1 {
        "sameEntry"
    } else if versions.contains(&None) {
        "differentEntry"
    } else if versions.len() > 1 {
        "differentVersion"
    } else {
        "sameVersionChanged"
    }
}

fn open_entry(path: &Path) -> Option<fs::File> {
    let entry = path.join("SKILL.md");
    if !plain_directory(path) || !regular_file(&entry) {
        return None;
    }
    let mut options = fs::File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(entry).ok()?;
    let opened = file.metadata().ok()?;
    if !opened.is_file() || redirected(&opened) {
        return None;
    }
    Some(file)
}

fn header(path: &Path) -> Option<String> {
    let file = open_entry(path)?;
    let mut bytes = Vec::new();
    file.take(64 * 1024).read_to_end(&mut bytes).ok()?;
    let text = std::str::from_utf8(&bytes)
        .ok()?
        .trim_start_matches('\u{feff}');
    let mut lines = text.split_inclusive('\n');
    let first = lines.next()?;
    if first.trim() != "---" {
        return None;
    }
    let mut len = first.len();
    for line in lines {
        len += line.len();
        if line.trim() == "---" {
            return Some(text[..len].to_owned());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(root: &Path, name: &str) -> PathBuf {
        let path = root.join(name);
        fs::create_dir_all(&path).unwrap();
        fs::write(
            path.join("SKILL.md"),
            format!("---\r\nname: {name}\r\ndescription: test\r\nmetadata:\r\n  version: 1.2.3\r\n---\r\nprivate body"),
        ).unwrap();
        path
    }

    #[test]
    fn comparisons_distinguish_alias_version_and_entry_changes() {
        let tmp = tempfile::tempdir().unwrap();
        let a = sample(tmp.path(), "demo");
        let b = sample(&tmp.path().join("other"), "demo");
        let paths = vec![a.clone(), b.clone()];
        let entry = b.join("SKILL.md");
        let write = |body| fs::write(&entry, body).unwrap();
        assert_eq!(compare_entries(&paths), "sameEntry");
        write("---\nname: demo\nversion: 1.2.3\n---\nchanged");
        assert_eq!(compare_entries(&paths), "sameVersionChanged");
        write("---\nname: demo\nversion: 2.0.0\n---\nchanged");
        assert_eq!(compare_entries(&paths), "differentVersion");
        fs::write(&entry, vec![b'x'; 512 * 1024 + 1]).unwrap();
        assert_eq!(compare_entries(&paths), "unverified");
        write("no version");
        assert_eq!(compare_entries(&paths), "differentEntry");
        fs::remove_file(&entry).unwrap();
        assert_eq!(compare_entries(&paths), "unverified");
        fs::hard_link(a.join("SKILL.md"), entry).unwrap();
        assert_eq!(compare_entries(&paths), "alias");
    }

    fn discovery(root: &Path) -> Discovery {
        Discovery {
            sources: Vec::new(),
            anchors: BTreeSet::new(),
            blocked: HashSet::new(),
            ignored: HashSet::from(["hidden".into()]),
            central: path_key(&root.join("central")),
        }
    }

    #[test]
    fn global_shared_copies_are_read_only_even_under_a_tool_alias() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let root = home.join(".agents/skills");
        sample(&root, "demo");
        let store = SkillStore::new(home.join("test.db"));
        store.ensure_schema().unwrap();
        let mut policy = discovery(home);
        policy.sources.push(Source::tool(root, "custom", "Custom"));
        let (items, _) = collect_sources(&store, home, policy, Scan::Adoption(None)).unwrap();
        assert!(items.is_empty());
    }

    #[test]
    fn same_name_different_paths_are_visible_but_registered_paths_and_aliases_are_not() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let first = root.join("first");
        let second = root.join("second");
        let a = sample(&first, "demo");
        let b = sample(&second, "demo");
        let registered = sample(&first, "registered");
        sample(&first, "hidden");
        sample(&first, "_shared");
        sample(&first, ".system");
        let policy = discovery(root);
        let mut seen = HashSet::from([path_key(&registered)]);
        let mut rows = Vec::new();
        for dir in [&first, &second, &first] {
            let mut source = Source::tool(dir.clone(), "example", "Example");
            collect(
                &policy,
                Scan::Inventory,
                &mut source,
                plain_skill_dirs(dir),
                &mut seen,
                &mut rows,
            );
        }
        finish(&mut rows, HashMap::new(), None);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].path, a);
        assert_eq!(rows[1].path, b);
        assert!(rows.iter().all(|row| row.conflict));
        assert_eq!(rows[0].version.as_deref(), Some("1.2.3"));
        assert_eq!(rows[0].description.as_deref(), Some("test"));
        assert!(!header(&a).unwrap().contains("private body"));
        finish(&mut rows, HashMap::new(), Some(&b));
        assert_eq!(rows.len(), 1);
        assert!(rows[0].conflict);
    }

    #[test]
    fn inventory_compares_same_name_without_binding_or_mutating_sources() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let store = SkillStore::new(home.join("hub.db"));
        store.ensure_schema().unwrap();
        let mut config = discovery(home);
        for tool in ["alpha", "beta"] {
            let root = home.join(tool);
            sample(&root, "demo");
            config.sources.push(Source::tool(root, tool, tool));
        }
        let rows = scan_sources(&store, home, config, None).unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows
            .iter()
            .all(|row| row.conflict && row.comparison == Some("sameEntry")));
        assert!(store.list_all_skill_target_paths().unwrap().is_empty());
    }

    #[test]
    fn account_identity_is_opaque_and_managed_names_are_conflicts() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let path = sample(root, "demo");
        let mut source = Source::tool(root.to_owned(), "account", "Example");
        source.kind = "account";
        source.user_id = "test-user".into();
        let mut rows = Vec::new();
        collect(
            &discovery(root),
            Scan::Inventory,
            &mut source,
            [path],
            &mut HashSet::new(),
            &mut rows,
        );
        finish(&mut rows, HashMap::from([("demo".into(), 1)]), None);
        assert!(rows[0].conflict);
        assert_eq!(rows[0].identity.len(), 64);
        assert!(!serde_json::to_string(&rows).unwrap().contains("test-user"));
    }

    #[test]
    fn bot_only_skills_use_their_real_directory_and_owner() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let store = SkillStore::new(home.join("test.db"));
        store.ensure_schema().unwrap();
        let bot = home.join(".orca/bots/bot");
        let direct = sample(&bot.join("skills"), "direct");
        let nested = sample(&bot.join(".agents/skills"), "nested");
        fs::write(
            bot.join("bot.json"),
            r#"{"id":"bot-id","agent":"codex","name":"Reviewer"}"#,
        )
        .unwrap();
        let rows = scan_sources(&store, home, discovery(home), None).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].path, direct);
        assert_eq!(rows[1].path, nested);
        assert!(!rows[0].conflict);
        assert!(rows[1].conflict);
        let (candidates, _) =
            collect_sources(&store, home, discovery(home), Scan::Adoption(None)).unwrap();
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].path, direct);
        assert!(rows
            .iter()
            .all(|r| r.kind == "bot" && r.owner == "Reviewer"));
        assert_eq!(rows[0].key, rows[1].key);
        assert!(!rows[0].key.is_empty());
        let mut blocked = discovery(home);
        blocked.blocked.insert("orca".into());
        assert!(scan_sources(&store, home, blocked, None)
            .unwrap()
            .is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn skips_links_at_every_level() {
        use std::os::unix::fs::symlink;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let real = sample(&root.join("real"), "demo");
        let skills = root.join("skills");
        fs::create_dir(&skills).unwrap();
        symlink(&real, skills.join("linked")).unwrap();
        let child = skills.join("child");
        fs::create_dir(&child).unwrap();
        symlink(real.join("SKILL.md"), child.join("SKILL.md")).unwrap();
        symlink(root.join("real"), root.join("alias")).unwrap();
        assert!(plain_skill_dirs(&skills).is_empty());
        assert!(plain_skill_dirs(&root.join("alias")).is_empty());
        assert!(plain_skill_dirs(&root.join("alias/demo")).is_empty());
    }
}
