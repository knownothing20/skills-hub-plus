//! 两种导出，用途完全不同，别混用：
//!
//! 1. **迁移包**（`export_bundle`）—— 换电脑跑 skill-hub。
//!    目标机装好 skill-hub 之后，母库路径由 exe 位置推导（见 `central_repo`）。
//!    因此迁移包只要是一个**同级带 `skills/` 的文件夹**，把 exe 一起放进去，
//!    目标机解压后双击即可运行、母库自动指向包内的 `skills/`，不需要额外配置。
//!    这里只做「按技能名复制目录 + 可选附带程序本体」，不压缩：
//!    目标机的动作就是双击，多一步解压反而更麻烦；而且程序本体 8 MB 以上，
//!    压缩收益很低。
//!
//! 2. **技能包**（`export_skill_packages`）—— 把技能导入到别的 AI 工具。
//!    每个技能一个 zip，压缩包根目录直接是 `SKILL.md`。这类导入器只看包根目录，
//!    套一层 `skills/foo/` 就会被判定成「缺少 SKILL.md」而拒绝。

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::core::central_repo::resolve_central_repo_path;
use crate::core::safe_fs::direct_skill_child;
use crate::core::skill_store::SkillStore;

/// 包内母库子目录名。目标机靠它把 `skills/` 认成母库。
const BUNDLE_SKILLS_DIR: &str = "skills";
/// 包内程序本体文件名（与 release 产物一致，便于目标机直接双击）。
const BUNDLE_EXE_NAME: &str = "skills-hub.exe";
/// 包内说明文件名。
const BUNDLE_README: &str = "使用说明.txt";

/// 不进入迁移包的目录：缓存或本地环境，目标机会自行重建，且体积可能很大。
const SKIP_DIR_NAMES: [&str; 5] = ["__pycache__", ".git", "node_modules", ".venv", "venv"];

pub struct ExportRequest {
    /// 要导出的技能名（母库下的目录名，已通过 `validate_skill_name` 校验）。
    pub skill_names: Vec<String>,
    /// 目标文件夹。不存在时自动创建。
    pub dest_dir: PathBuf,
    /// 是否把当前运行的程序本体一起放进包里。
    pub include_exe: bool,
}

pub struct ExportSummary {
    pub dest_dir: PathBuf,
    pub skill_names: Vec<String>,
    pub file_count: usize,
    pub total_bytes: u64,
    pub exe_included: bool,
    /// 因为不在母库里而跳过的名字。
    pub skipped: Vec<String>,
}

/// 把选中的技能导出成一个可直接在目标机运行的文件夹。
pub fn export_bundle<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    store: &SkillStore,
    request: &ExportRequest,
) -> Result<ExportSummary> {
    if request.skill_names.is_empty() {
        anyhow::bail!("EXPORT_EMPTY|请先选择要导出的技能");
    }

    let central = resolve_central_repo_path(app, store)?;
    if !central.is_dir() {
        anyhow::bail!("EXPORT_NO_CENTRAL|母库目录不存在：{}", central.display());
    }

    let dest = request.dest_dir.clone();
    let bundle_skills = dest.join(BUNDLE_SKILLS_DIR);
    // 包内 skills/ 若与母库重合（选了母库本身，或选了母库的父目录），
    // 复制源和目标会是同一个目录，`fs::copy` 会把源文件截断。必须在动手前拒绝。
    if is_within(&bundle_skills, &central) {
        anyhow::bail!(
            "EXPORT_INTO_CENTRAL|目标文件夹不能是母库本身，也不能放在母库内部（{}）",
            central.display()
        );
    }

    fs::create_dir_all(&bundle_skills)
        .with_context(|| format!("create {}", bundle_skills.display()))?;

    let mut exported: Vec<String> = Vec::new();
    let mut skipped: Vec<String> = Vec::new();
    let mut file_count = 0usize;
    let mut total_bytes = 0u64;

    for name in &request.skill_names {
        // `direct_skill_child` 内部会做 `validate_skill_name`，这里不必重复。
        let source = direct_skill_child(&central, name)?;
        if !source.is_dir() {
            skipped.push(name.clone());
            continue;
        }
        let target = bundle_skills.join(name);
        let stats =
            copy_skill_tree(&source, &target).with_context(|| format!("copy skill {name}"))?;
        file_count += stats.0;
        total_bytes += stats.1;
        exported.push(name.clone());
    }

    if exported.is_empty() {
        anyhow::bail!("EXPORT_NOTHING|选中的技能在母库里都不存在，没有可导出的内容");
    }

    let exe_included = if request.include_exe {
        copy_current_exe(&dest)?
    } else {
        false
    };

    write_readme(&dest, &exported, exe_included)?;

    Ok(ExportSummary {
        dest_dir: dest,
        skill_names: exported,
        file_count,
        total_bytes,
        exe_included,
        skipped,
    })
}

pub struct ExportPackagesRequest {
    /// 要导出的技能名（母库下的目录名）。
    pub skill_names: Vec<String>,
    /// 压缩包输出目录。不存在时自动创建。
    pub dest_dir: PathBuf,
}

pub struct ExportPackagesSummary {
    pub dest_dir: PathBuf,
    /// 生成的压缩包文件名（如 `foo.zip`），顺序与请求一致。
    pub packages: Vec<String>,
    pub file_count: usize,
    pub total_bytes: u64,
    /// 因为不在母库里而跳过的名字。
    pub skipped: Vec<String>,
}

/// 把每个选中的技能打成独立 zip，**压缩包根目录直接就是 `SKILL.md`**。
///
/// 这是给「导入到其它 AI 工具」用的：那类导入器只看压缩包根目录，
/// 一旦套成 `skills/foo/SKILL.md` 就会被判定成「缺少 SKILL.md」而拒绝导入。
/// 所以这里刻意不复用迁移包的目录层级——两者的目标完全不同：
///   - 迁移包：给 skill-hub 自己搬家，必须保留 `skills/` 层级和 exe
///   - 技能包：给别的工具导入，必须让 SKILL.md 位于压缩包根部
pub fn export_skill_packages<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    store: &SkillStore,
    request: &ExportPackagesRequest,
) -> Result<ExportPackagesSummary> {
    if request.skill_names.is_empty() {
        anyhow::bail!("EXPORT_EMPTY|请先选择要导出的技能");
    }

    let central = resolve_central_repo_path(app, store)?;
    if !central.is_dir() {
        anyhow::bail!("EXPORT_NO_CENTRAL|母库目录不存在：{}", central.display());
    }

    let dest = request.dest_dir.clone();
    // 把压缩包写进母库会污染母库（还可能被下一次扫描当成新技能），直接拒绝。
    if is_within(&dest, &central) {
        anyhow::bail!(
            "EXPORT_INTO_CENTRAL|目标文件夹不能是母库本身，也不能放在母库内部（{}）",
            central.display()
        );
    }
    fs::create_dir_all(&dest).with_context(|| format!("create {}", dest.display()))?;

    let mut packages: Vec<String> = Vec::new();
    let mut skipped: Vec<String> = Vec::new();
    let mut file_count = 0usize;
    let mut total_bytes = 0u64;

    for name in &request.skill_names {
        let source = direct_skill_child(&central, name)?;
        if !source.is_dir() {
            skipped.push(name.clone());
            continue;
        }
        let file_name = format!("{name}.zip");
        let zip_path = dest.join(&file_name);
        let (files, bytes) =
            write_skill_zip(&source, &zip_path).with_context(|| format!("zip skill {name}"))?;
        file_count += files;
        total_bytes += bytes;
        packages.push(file_name);
    }

    if packages.is_empty() {
        anyhow::bail!("EXPORT_NOTHING|选中的技能在母库里都不存在，没有可导出的内容");
    }

    Ok(ExportPackagesSummary {
        dest_dir: dest,
        packages,
        file_count,
        total_bytes,
        skipped,
    })
}

/// 把技能目录写进 zip，条目名相对技能根目录（`SKILL.md`、`scripts/x.py`…）。
/// 返回 (文件数, 原始字节数)。
fn write_skill_zip(source: &Path, zip_path: &Path) -> Result<(usize, u64)> {
    let file =
        fs::File::create(zip_path).with_context(|| format!("create {}", zip_path.display()))?;
    let mut writer = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);

    let mut files = 0usize;
    let mut bytes = 0u64;
    // 显式栈而不是递归：技能目录层级不深，但这样不必担心深目录爆栈。
    let mut pending = vec![source.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir).with_context(|| format!("read {}", dir.display()))? {
            let entry = entry?;
            let name = entry.file_name();
            let name_str: &str = &name.to_string_lossy();
            let path = entry.path();
            let file_type = entry.file_type()?;
            if file_type.is_dir() {
                if SKIP_DIR_NAMES.contains(&name_str) {
                    continue;
                }
                pending.push(path);
            } else if file_type.is_file() {
                // 相对路径 = 压缩包内路径。根目录就是技能根，不能再套一层名字。
                let relative = path
                    .strip_prefix(source)
                    .with_context(|| format!("strip prefix {}", path.display()))?;
                // zip 规范要求用 `/` 分隔，Windows 的 `\` 会让部分解压器建出怪目录名。
                let entry_name = relative.to_string_lossy().replace('\\', "/");
                writer
                    .start_file(entry_name, options)
                    .with_context(|| format!("add {} to zip", path.display()))?;
                let mut input =
                    fs::File::open(&path).with_context(|| format!("open {}", path.display()))?;
                bytes += std::io::copy(&mut input, &mut writer)
                    .with_context(|| format!("write {}", path.display()))?;
                files += 1;
            }
            // 符号链接不打包：跨机器后目标可能不存在，且不该外带。
        }
    }
    writer.finish().context("finish zip")?;
    Ok((files, bytes))
}

/// 递归复制一个技能目录，跳过缓存目录。返回 (文件数, 总字节数)。
fn copy_skill_tree(source: &Path, target: &Path) -> Result<(usize, u64)> {
    let mut files = 0usize;
    let mut bytes = 0u64;
    fs::create_dir_all(target).with_context(|| format!("create {}", target.display()))?;
    for entry in fs::read_dir(source).with_context(|| format!("read {}", source.display()))? {
        let entry = entry?;
        let name = entry.file_name();
        let name_str: &str = &name.to_string_lossy();
        let path = entry.path();
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            if SKIP_DIR_NAMES.contains(&name_str) {
                continue;
            }
            let (child_files, child_bytes) = copy_skill_tree(&path, &target.join(&name))?;
            files += child_files;
            bytes += child_bytes;
        } else if file_type.is_file() {
            let dest_file = target.join(&name);
            fs::copy(&path, &dest_file)
                .with_context(|| format!("copy {} -> {}", path.display(), dest_file.display()))?;
            files += 1;
            bytes += fs::metadata(&dest_file).map_or(0, |meta| meta.len());
        }
        // 符号链接一律不复制：跨机器后目标可能不存在，且安全上不该外带。
    }
    Ok((files, bytes))
}

/// 把当前运行的程序本体复制进包内。返回是否成功放进去。
fn copy_current_exe(dest: &Path) -> Result<bool> {
    let exe = match std::env::current_exe() {
        Ok(path) => path,
        Err(err) => {
            log::warn!("export bundle: cannot resolve current exe: {err}");
            return Ok(false);
        }
    };
    if !exe.is_file() {
        log::warn!(
            "export bundle: current exe is not a file: {}",
            exe.display()
        );
        return Ok(false);
    }
    let target = dest.join(BUNDLE_EXE_NAME);
    // 目标就是自己时不要复制（原地导出会截断正在运行的程序）。
    let same_file = match (exe.canonicalize(), target.canonicalize()) {
        (Ok(from), Ok(to)) => from == to,
        _ => false,
    };
    if same_file {
        log::warn!("export bundle: skipping self-copy of {}", exe.display());
        return Ok(false);
    }
    fs::copy(&exe, &target)
        .with_context(|| format!("copy exe {} -> {}", exe.display(), target.display()))?;
    Ok(true)
}

fn write_readme(dest: &Path, skills: &[String], exe_included: bool) -> Result<()> {
    let mut text = String::new();
    text.push_str("skill-hub 迁移包\n");
    text.push_str("================\n\n");
    text.push_str(&format!("包含 {} 个技能：\n", skills.len()));
    for name in skills {
        text.push_str("  - ");
        text.push_str(name);
        text.push('\n');
    }
    text.push('\n');
    if exe_included {
        text.push_str("使用方式：\n");
        text.push_str("  1. 把整个文件夹复制到目标机器（任意位置，不需要管理员权限）。\n");
        text.push_str("  2. 双击 skills-hub.exe 运行。母库会自动指向同级的 skills\\ 目录。\n");
        text.push_str("  3. 在界面里全选技能，批量同步到该机器已安装的软件。\n\n");
    } else {
        text.push_str("使用方式：\n");
        text.push_str(
            "  1. 把 skills\\ 目录下的技能放进目标机器母库（与 skills-hub.exe 同级）。\n",
        );
        text.push_str("  2. 启动 skill-hub，它会自动登记这些技能。\n");
        text.push_str("  3. 在界面里全选技能，批量同步到该机器已安装的软件。\n\n");
    }
    text.push_str("注意：\n");
    text.push_str("  - 技能在软件启动时读取，已打开的会话不会热重载，需要新开对话。\n");
    text.push_str("  - 目标机器只需要安装它实际用到的软件，多余的技能留在库里不下发即可。\n");

    let path = dest.join(BUNDLE_README);
    fs::write(&path, text).with_context(|| format!("write {}", path.display()))?;
    Ok(())
}

/// `child` 是否位于 `parent` 之内（含相等）。
fn is_within(child: &Path, parent: &Path) -> bool {
    let Ok(child) = child.canonicalize() else {
        // 目标还不存在时用字面比较兜底，避免因为 canonicalize 失败而漏判。
        return child.starts_with(parent);
    };
    let Ok(parent) = parent.canonicalize() else {
        return false;
    };
    child.starts_with(&parent)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 这是用户实际踩到的坑：导出包根目录是 `skills/foo/SKILL.md`，
    /// 导入到 Gemini 这类工具时被判定「缺少 SKILL.md」。技能包的条目名
    /// 必须是相对技能根目录的路径，`SKILL.md` 直接位于包根。
    #[test]
    fn skill_zip_puts_skill_md_at_root() {
        let dir = tempfile::tempdir().unwrap();
        let skill = dir.path().join("demo-skill");
        fs::create_dir_all(skill.join("scripts")).unwrap();
        fs::write(skill.join("SKILL.md"), "# demo\n").unwrap();
        fs::write(skill.join("scripts/run.py"), "print(1)\n").unwrap();
        // 缓存目录必须被跳过，否则包体积会被 node_modules 撑爆
        fs::create_dir_all(skill.join("node_modules/pkg")).unwrap();
        fs::write(skill.join("node_modules/pkg/index.js"), "x").unwrap();

        let zip_path = dir.path().join("demo-skill.zip");
        let (files, bytes) = write_skill_zip(&skill, &zip_path).unwrap();
        assert_eq!(files, 2, "只应有 SKILL.md 与 scripts/run.py");
        assert!(bytes > 0);

        let mut archive = zip::ZipArchive::new(fs::File::open(&zip_path).unwrap()).unwrap();
        let names: Vec<String> = (0..archive.len())
            .map(|i| archive.by_index(i).unwrap().name().to_string())
            .collect();

        assert!(
            names.contains(&"SKILL.md".to_string()),
            "SKILL.md 必须在压缩包根目录，实际条目：{names:?}"
        );
        assert!(names.contains(&"scripts/run.py".to_string()));
        assert!(
            !names.iter().any(|n| n.starts_with("node_modules")),
            "缓存目录不该进包：{names:?}"
        );
        // 不能再套一层技能名目录
        assert!(
            !names.iter().any(|n| n.starts_with("demo-skill/")),
            "压缩包内不该再有技能名这一层：{names:?}"
        );
    }
}
