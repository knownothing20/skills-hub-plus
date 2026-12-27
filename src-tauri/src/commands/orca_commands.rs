use super::common::format_anyhow_error;
use crate::core::{
    orca::{self, Change, Overview},
    skill_store::SkillStore,
};
use tauri::State;

async fn execute(
    store: &SkillStore,
    change: Option<Change>,
    apply: bool,
) -> Result<Overview, String> {
    let store = store.clone();
    tauri::async_runtime::spawn_blocking(move || orca::overview(&store, change, apply))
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
