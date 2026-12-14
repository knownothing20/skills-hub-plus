use tauri::State;

use crate::core::library_health::{library_health_report, LibraryHealthReport};
use crate::core::skill_store::SkillStore;

use super::common::format_anyhow_error;

#[tauri::command]
pub async fn get_library_health(
    app: tauri::AppHandle,
    store: State<'_, SkillStore>,
) -> Result<LibraryHealthReport, String> {
    let store = store.inner().clone();
    tauri::async_runtime::spawn_blocking(move || library_health_report(&app, &store))
        .await
        .map_err(|err| err.to_string())?
        .map_err(format_anyhow_error)
}

#[derive(serde::Serialize)]
pub struct LibraryOverviewDto {
    health: LibraryHealthReport,
    copies: Vec<super::stale_commands::StaleCopyStatusDto>,
    mirrors: Vec<crate::core::mirror_check::StaleMirror>,
    versions: std::collections::HashMap<String, std::collections::HashMap<String, String>>,
    files_read: usize,
    bytes_read: u64,
}

#[tauri::command]
pub async fn get_library_overview(
    app: tauri::AppHandle,
    store: State<'_, SkillStore>,
    cache: State<'_, std::sync::Arc<crate::core::overview::OverviewCache>>,
    force: bool,
    check: bool,
) -> Result<LibraryOverviewDto, String> {
    let store = store.inner().clone();
    let cache = cache.inner().clone();
    tauri::async_runtime::spawn_blocking(move || -> anyhow::Result<_> {
        let central = crate::core::central_repo::resolve_central_repo_path(&app, &store)?;
        let view = cache.report(&store, &central, force, check)?;
        let mut labels = std::collections::HashMap::new();
        if !view.copies.is_empty() {
            for tool in super::common::runtime_tools(&store, true)? {
                labels.insert(tool.key, tool.label);
            }
        }
        let copies = view
            .copies
            .into_iter()
            .map(|status| {
                let label = labels
                    .get(&status.tool)
                    .cloned()
                    .unwrap_or_else(|| status.tool.clone());
                super::stale_commands::StaleCopyStatusDto::from_status(status, label)
            })
            .collect();
        Ok(LibraryOverviewDto {
            health: view.health,
            copies,
            mirrors: view.mirrors,
            versions: view.versions,
            files_read: view.files_read,
            bytes_read: view.bytes_read,
        })
    })
    .await
    .map_err(|err| err.to_string())?
    .map_err(format_anyhow_error)
}
