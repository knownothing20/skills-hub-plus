use crate::core::{
    skill_store::SkillStore,
    usage::{self, UsageSnapshot},
};

#[tauri::command]
pub(crate) async fn usage_snapshot(
    store: tauri::State<'_, SkillStore>,
    older: bool,
) -> Result<UsageSnapshot, String> {
    let path = store.db_path().with_file_name("usage-cache-v1.sqlite");
    tauri::async_runtime::spawn_blocking(move || usage::snapshot(&path, older))
        .await
        .map_err(|_| "usage_worker".to_owned())?
        .map_err(|_| "usage_unavailable".to_owned())
}
