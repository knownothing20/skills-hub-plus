//! 打开文件夹（资源管理器 / Finder / 文件管理器）。
//!
//! 为什么不直接用 `@tauri-apps/plugin-opener` 的 `openPath`：
//!
//! 那个命令要过 ACL。`open_path` 必须显式授权成 `opener:allow-open-path`，
//! 而且一旦授权就带出 scope 问题——`Scope::is_path_allowed` 是拿
//! `allowed` 里的 path 条目跟目标路径做 glob 匹配（`tauri::fs::Scope`），
//! 没配 path 条目时**任何路径都不放行**。要覆盖任意技能目录，就得把
//! `$HOME/**` 这种一揽子路径写进 capabilities，等于把整个家目录的
//! 打开权限都开出去，不如不加。
//!
//! 结果就是用户点了「在资源管理器中打开」什么都发生不了——真实报错是
//! `Command plugin:opener|open_path not allowed by ACL`，而前端又把它
//! 吞成了不起眼的一个 toast，看起来像按钮坏了。
//!
//! 这里改走应用自己的命令：不自带 ACL scope，路径由业务决定，更贴合
//! 「打开我自己管的技能目录」这一件事。`openUrl` 仍然走插件（那条只开
//! 一个固定的仓库链接，ACL 白名单很小，没必要动）。

use std::path::{Path, PathBuf};

/// 按平台调系统文件管理器，不等待子进程（explorer 的退出码不可靠）。
///
/// 决定要打开哪个目录。
///
/// 拆成独立函数是为了能测：`open_path_native` 会真的拉起资源管理器，
/// 测试环境里不能跑，但「传文件时该退回它所在的目录」这个判断得验。
pub fn resolve_open_target(path: &Path) -> PathBuf {
    if path.is_file() {
        path.parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| path.to_path_buf())
    } else {
        path.to_path_buf()
    }
}

/// 目录直接打开；文件则打开它所在的目录——本应用所有调用点传的都是技能
/// 目录，文件这一支只是兜底，避免哪天传进来个 SKILL.md 就静默失败。
pub fn open_path_native(path: &Path) -> anyhow::Result<()> {
    let target: PathBuf = resolve_open_target(path);

    // 目录不存在时先建出来：用户点「打开」多半是想去那里看看，
    // 弹个错误不如给他一个空目录。建不出来才报错。
    if !target.exists() {
        std::fs::create_dir_all(&target)
            .map_err(|err| anyhow::anyhow!("无法创建目录 {}：{err}", target.display()))?;
    }

    #[cfg(target_os = "windows")]
    {
        // explorer.exe 对成功也常返 1，所以只看能不能 spawn，不看退出码。
        std::process::Command::new("explorer")
            .arg(&target)
            .spawn()
            .map_err(|err| anyhow::anyhow!("无法启动资源管理器：{err}"))?;
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(&target)
            .spawn()
            .map_err(|err| anyhow::anyhow!("无法启动 Finder：{err}"))?;
    }
    #[cfg(target_os = "linux")]
    {
        std::process::Command::new("xdg-open")
            .arg(&target)
            .spawn()
            .map_err(|err| anyhow::anyhow!("无法启动文件管理器：{err}"))?;
    }

    Ok(())
}

/// 在系统文件管理器里打开一个路径。
///
/// 前端所有「打开目录」入口都走这里，不再依赖 plugin-opener 的 ACL。
#[tauri::command]
pub async fn open_in_explorer(path: String) -> Result<(), String> {
    // 空路径直接拒掉：explorer.exe 传空参会打开「此电脑」，看着像成功了，
    // 其实用户点的是某个技能却什么都没定位到。
    if path.trim().is_empty() {
        return Err("EMPTY_PATH|路径为空，无法打开".to_string());
    }
    let path = PathBuf::from(&path);
    open_path_native(&path).map_err(|err| format!("OPEN_FAILED|{err:#}"))
}
