//! 跨机器迁移：把选中的技能（可选连同程序本体）导出成一个可在目标机直接运行的文件夹。

use serde::Serialize;
use tauri::State;

use crate::core::migration::{
    export_bundle, export_skill_packages as export_skill_packages_core, ExportPackagesRequest,
    ExportRequest,
};
use crate::core::skill_store::SkillStore;

#[derive(Serialize)]
pub struct ExportBundleResultDto {
    /// 最终落盘的文件夹。
    pub dest_dir: String,
    /// 真正导出的技能名（顺序与请求一致）。
    pub skill_names: Vec<String>,
    /// 导出的文件总数（不含说明文件与程序本体）。
    pub file_count: usize,
    /// 导出的技能内容总字节数。
    pub total_bytes: u64,
    /// 是否把程序本体放进了包里。
    pub exe_included: bool,
    /// 因为母库里找不到而跳过的名字。
    pub skipped: Vec<String>,
}

/// 导出迁移包。`skill_names` 是母库下的目录名，不是数据库 id。
#[tauri::command]
#[allow(non_snake_case)]
pub async fn export_skills_bundle(
    app: tauri::AppHandle,
    store: State<'_, SkillStore>,
    skillNames: Vec<String>,
    destDir: String,
    includeExe: bool,
) -> Result<ExportBundleResultDto, String> {
    let store = store.inner().clone();
    tauri::async_runtime::spawn_blocking(move || -> anyhow::Result<ExportBundleResultDto> {
        let request = ExportRequest {
            skill_names: skillNames,
            dest_dir: std::path::PathBuf::from(destDir),
            include_exe: includeExe,
        };
        let summary = export_bundle(&app, &store, &request)?;
        Ok(ExportBundleResultDto {
            dest_dir: summary.dest_dir.to_string_lossy().to_string(),
            skill_names: summary.skill_names,
            file_count: summary.file_count,
            total_bytes: summary.total_bytes,
            exe_included: summary.exe_included,
            skipped: summary.skipped,
        })
    })
    .await
    .map_err(|err| err.to_string())?
    .map_err(|err| format!("{err:#}"))
}

#[derive(Serialize)]
pub struct ExportSkillPackagesResultDto {
    /// 压缩包输出目录。
    pub dest_dir: String,
    /// 生成的压缩包文件名（如 `foo.zip`）。
    pub packages: Vec<String>,
    /// 打进包里的文件总数。
    pub file_count: usize,
    /// 原始内容总字节数（压缩前）。
    pub total_bytes: u64,
    /// 因为母库里找不到而跳过的名字。
    pub skipped: Vec<String>,
}

/// 导出技能包：每个技能一个 zip，压缩包根目录直接是 `SKILL.md`。
/// 与 `export_skills_bundle`（迁移包）用途不同，别互相替代。
#[tauri::command]
#[allow(non_snake_case)]
pub async fn export_skill_packages(
    app: tauri::AppHandle,
    store: State<'_, SkillStore>,
    skillNames: Vec<String>,
    destDir: String,
) -> Result<ExportSkillPackagesResultDto, String> {
    let store = store.inner().clone();
    tauri::async_runtime::spawn_blocking(move || -> anyhow::Result<ExportSkillPackagesResultDto> {
        let request = ExportPackagesRequest {
            skill_names: skillNames,
            dest_dir: std::path::PathBuf::from(destDir),
        };
        let summary = export_skill_packages_core(&app, &store, &request)?;
        Ok(ExportSkillPackagesResultDto {
            dest_dir: summary.dest_dir.to_string_lossy().to_string(),
            packages: summary.packages,
            file_count: summary.file_count,
            total_bytes: summary.total_bytes,
            skipped: summary.skipped,
        })
    })
    .await
    .map_err(|err| err.to_string())?
    .map_err(|err| format!("{err:#}"))
}
