use crate::core::usage::{self, UsageSnapshot};

#[tauri::command]
pub(crate) async fn usage_snapshot(older: bool) -> Result<UsageSnapshot, String> {
    tauri::async_runtime::spawn_blocking(move || usage::snapshot(older))
        .await
        .map_err(|_| "usage_worker".to_owned())?
        .map_err(|_| "usage_unavailable".to_owned())
}
