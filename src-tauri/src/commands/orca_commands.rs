use super::common::format_anyhow_error;
use crate::core::{
    bot_sync::{self as engine, Change, Overview},
    managed_folders::{self, Folder, Registration},
    skill_store::SkillStore,
};
use tauri::State;

async fn execute(
    store: &SkillStore,
    change: Option<Change>,
    apply: bool,
) -> Result<Overview, String> {
    let store = store.clone();
    tauri::async_runtime::spawn_blocking(move || engine::overview(&store, change, apply))
        .await
        .map_err(|e| e.to_string())?
        .map_err(format_anyhow_error)
}

#[tauri::command]
pub async fn orca_overview(store: State<'_, SkillStore>) -> Result<Overview, String> {
    execute(store.inner(), None, false).await
}

#[tauri::command]
pub async fn orca_configure(
    store: State<'_, SkillStore>,
    change: Change,
) -> Result<Overview, String> {
    execute(store.inner(), Some(change), true).await
}

#[tauri::command]
pub async fn orca_sync(store: State<'_, SkillStore>) -> Result<Overview, String> {
    execute(store.inner(), None, true).await
}

#[tauri::command]
pub async fn get_bot_runtime_health(
    store: State<'_, SkillStore>,
) -> Result<Vec<engine::RuntimeHealth>, String> {
    let store = SkillStore::read_only(store.db_path().to_owned());
    tauri::async_runtime::spawn_blocking(move || engine::runtime_health(&store))
        .await
        .map_err(|_| "Bot runtime health unavailable".to_owned())?
        .map_err(|_| "Bot runtime health unavailable".to_owned())
}

#[tauri::command]
pub async fn get_bot_engine_view(
    store: State<'_, SkillStore>,
) -> Result<Vec<engine::EngineView>, String> {
    let store = SkillStore::read_only(store.db_path().to_owned());
    tauri::async_runtime::spawn_blocking(move || engine::engine_view(&store))
        .await
        .map_err(|_| "Bot engine view unavailable".to_owned())?
        .map_err(|_| "Bot engine view unavailable".to_owned())
}

#[tauri::command]
pub async fn acknowledge_bot_engines(
    store: State<'_, SkillStore>,
    reviewed: std::collections::BTreeMap<String, String>,
) -> Result<(), String> {
    let store = store.inner().clone();
    tauri::async_runtime::spawn_blocking(move || engine::acknowledge_engines(&store, reviewed))
        .await
        .map_err(|e| e.to_string())?
        .map_err(format_anyhow_error)
}

#[tauri::command]
pub async fn bot_overview(store: State<'_, SkillStore>) -> Result<Overview, String> {
    execute(store.inner(), None, false).await
}
#[tauri::command]
pub async fn bot_configure(
    store: State<'_, SkillStore>,
    change: Change,
) -> Result<Overview, String> {
    execute(store.inner(), Some(change), true).await
}
#[tauri::command]
pub async fn bot_sync(store: State<'_, SkillStore>) -> Result<Overview, String> {
    execute(store.inner(), None, true).await
}

#[tauri::command]
pub async fn register_managed_folder(
    app: tauri::AppHandle,
    store: State<'_, SkillStore>,
    input: Registration,
) -> Result<Folder, String> {
    let store = store.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let central = crate::core::central_repo::resolve_central_repo_path(&app, &store)?;
        managed_folders::register(&store, &central, input)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(format_anyhow_error)
}
#[tauri::command]
pub async fn list_managed_folders(store: State<'_, SkillStore>) -> Result<Vec<Folder>, String> {
    let store = store.inner().clone();
    tauri::async_runtime::spawn_blocking(move || managed_folders::load(&store))
        .await
        .map_err(|e| e.to_string())?
        .map_err(format_anyhow_error)
}
#[tauri::command]
pub async fn unregister_managed_folder(
    store: State<'_, SkillStore>,
    key: String,
) -> Result<(), String> {
    let store = store.inner().clone();
    tauri::async_runtime::spawn_blocking(move || managed_folders::unregister(&store, &key))
        .await
        .map_err(|e| e.to_string())?
        .map_err(format_anyhow_error)
}
