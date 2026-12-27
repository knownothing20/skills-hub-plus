//! Explicitly registered, independent Skills roots. Never infer an identity
//! from a display name, nor create or remove a user's root directory.
use super::{
    safe_fs::{self, lock_central_mutation},
    skill_store::SkillStore,
    tool_adapters::{self, AccountIdentity, SkillRootInstance},
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Component, Path, PathBuf},
};

const SETTING: &str = "managed_folders_v1";
const ACCOUNT_PREFIX: &str = "folder_account_";

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Bot,
    Account,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Folder {
    pub key: String,
    pub kind: Kind,
    pub provider: String,
    pub name: String,
    pub root: PathBuf,
    pub identity: String,
}

#[derive(Deserialize)]
pub struct Registration {
    pub kind: Kind,
    pub provider: String,
    pub name: String,
    pub root: PathBuf,
}

pub fn load(store: &SkillStore) -> Result<Vec<Folder>> {
    let raw = store.get_setting(SETTING)?;
    Ok(serde_json::from_str(raw.as_deref().unwrap_or("[]"))?)
}

pub fn is_folder_account(key: &str) -> bool {
    key.starts_with(ACCOUNT_PREFIX)
}

pub fn is_account_tool(key: &str) -> bool {
    static KEYS: std::sync::OnceLock<Vec<&'static str>> = std::sync::OnceLock::new();
    is_folder_account(key)
        || KEYS
            .get_or_init(|| {
                tool_adapters::default_tool_adapters()
                    .into_iter()
                    .filter(|a| a.instance_rule.is_some())
                    .map(|a| a.id.as_key())
                    .collect()
            })
            .contains(&key)
}

fn identity(path: &Path) -> Result<String> {
    ensure!(
        path.is_absolute()
            && path.parent().is_some()
            && !path.components().any(|v| matches!(v, Component::ParentDir)),
        "FOLDER_PATH"
    );
    #[cfg(windows)]
    ensure!(
        matches!(path.components().next(),Some(Component::Prefix(p)) if matches!(p.kind(),std::path::Prefix::Disk(_))),
        "FOLDER_PATH"
    );
    for p in path.ancestors() {
        let meta = fs::symlink_metadata(p)?;
        ensure!(meta.is_dir(), "FOLDER_PATH");
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            ensure!(meta.file_attributes() & 0x400 == 0, "FOLDER_PATH");
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
        use windows_sys::Win32::Storage::FileSystem::{
            GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT,
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
        };
        let handle = fs::File::options()
            .access_mode(FILE_READ_ATTRIBUTES)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: the directory handle and writable result live for the entire call.
        if unsafe { GetFileInformationByHandle(handle.as_raw_handle(), &mut info) } == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        ensure!(
            info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            "FOLDER_PATH"
        );
        Ok(format!(
            "{}:{}:{}:{}:{}",
            info.dwVolumeSerialNumber,
            info.nFileIndexHigh,
            info.nFileIndexLow,
            info.ftCreationTime.dwHighDateTime,
            info.ftCreationTime.dwLowDateTime
        ))
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let m = fs::metadata(path)?;
        Ok(format!("{}:{}", m.dev(), m.ino()))
    }
    #[cfg(not(any(unix, windows)))]
    Ok(format!("{:?}", fs::metadata(path)?.created()?))
}

impl Folder {
    pub fn check(&self) -> Result<()> {
        ensure!(identity(&self.root)? == self.identity, "FOLDER_CHANGED");
        Ok(())
    }
    pub fn account(&self) -> SkillRootInstance {
        let exists = self.check().is_ok();
        SkillRootInstance {
            provider: Some(self.provider.clone()),
            manual: true,
            tool: self.key.clone(),
            label: self.provider.clone(),
            instance: String::new(),
            path: self.root.to_string_lossy().into_owned(),
            is_primary: true,
            exists,
            skills: if exists {
                tool_adapters::list_skill_dirs(&self.root)
            } else {
                vec![]
            },
            account: AccountIdentity {
                display_name: self.name.clone(),
                user_id: self.key.clone(),
                signed_in: exists,
                ..Default::default()
            },
        }
    }
}

pub fn account(store: &SkillStore, key: &str) -> Result<Folder> {
    let folder = load(store)?
        .into_iter()
        .find(|f| f.kind == Kind::Account && f.key == key)
        .context("ACCOUNT_CHANGED")?;
    folder.check()?;
    Ok(folder)
}

fn overlaps(a: &Path, b: &Path) -> bool {
    a.ancestors().any(|p| safe_fs::lexical_paths_agree(p, b))
        || b.ancestors().any(|p| safe_fs::lexical_paths_agree(p, a))
}

pub(super) fn ensure_separate(root: &Path, protected: &Path) -> Result<()> {
    ensure!(!overlaps(root, protected), "FOLDER_OVERLAP");
    if let (Ok(a), Ok(b)) = (root.canonicalize(), protected.canonicalize()) {
        ensure!(!overlaps(&a, &b), "FOLDER_OVERLAP");
    }
    Ok(())
}

pub fn register(store: &SkillStore, central: &Path, input: Registration) -> Result<Folder> {
    let _guard = lock_central_mutation()?;
    let mut folders = load(store)?;
    let provider = input.provider.trim().to_string();
    let name = input.name.trim().to_string();
    ensure!(
        [&name, &provider]
            .iter()
            .all(|s| !s.is_empty() && s.chars().count() <= 80 && !s.chars().any(char::is_control)),
        "FOLDER_LABEL"
    );
    let root = input.root;
    let id = identity(&root)?;
    ensure!(!root.join("SKILL.md").exists(), "FOLDER_PATH");
    root.canonicalize()?;
    let mut reserved = tool_adapters::managed_skill_roots(store);
    for tool in tool_adapters::load_tool_config(store)?.custom_tools {
        reserved.push(tool_adapters::expand_custom_tool_path(&tool.skills_dir)?);
    }
    reserved.push(central.to_path_buf());
    if let Some(home) = dirs::home_dir() {
        reserved.push(home.join(".orca/bots"));
    }
    reserved.extend(folders.iter().map(|f| f.root.clone()));
    for protected in reserved {
        ensure_separate(&root, &protected)?;
    }
    ensure!(
        !folders.iter().any(|f| f.kind == input.kind
            && f.provider.eq_ignore_ascii_case(&provider)
            && f.name.eq_ignore_ascii_case(&name)),
        "FOLDER_DUPLICATE"
    );
    let prefix = match input.kind {
        Kind::Bot => "folder_bot_",
        Kind::Account => ACCOUNT_PREFIX,
    };
    let folder = Folder {
        key: format!("{prefix}{}", uuid::Uuid::new_v4().simple()),
        kind: input.kind,
        provider,
        name,
        root,
        identity: id,
    };
    folders.push(folder.clone());
    store.set_setting(SETTING, &serde_json::to_string(&folders)?)?;
    Ok(folder)
}

pub fn unregister(store: &SkillStore, key: &str) -> Result<()> {
    let _guard = lock_central_mutation()?;
    let _bots = super::bot_sync::lock()?;
    let mut folders = load(store)?;
    let item = folders
        .iter()
        .find(|f| f.key == key)
        .context("FOLDER_UNKNOWN")?;
    match item.kind {
        Kind::Account => ensure!(
            store.list_skill_targets_by_tool(key)?.is_empty(),
            "FOLDER_ASSIGNED"
        ),
        Kind::Bot => super::bot_sync::forget_empty(store, key)?,
    }
    folders.retain(|f| f.key != key);
    store.set_setting(SETTING, &serde_json::to_string(&folders)?)
}
