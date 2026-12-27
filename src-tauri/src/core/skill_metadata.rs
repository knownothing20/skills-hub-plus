#[cfg(not(windows))]
use std::fs::Metadata;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path};

use anyhow::{bail, Context, Result};
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;

const MAX_OPENAI_YAML_BYTES: u64 = 64 * 1024;
const MAX_ICON_BYTES: u64 = 128 * 1024;
const MAX_RASTER_DIMENSION: u32 = 512;
const MAX_RASTER_PIXELS: u64 = 262_144;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SkillUiMetadata {
    pub icon_data_url: Option<String>,
    pub brand_color: Option<String>,
    /// 技能自己声明的版本号（如 `0.6.0`），来自 `manifest.json` 的 `version`
    /// 或 `SKILL.md` frontmatter 的 `version:`。
    ///
    /// 为什么需要它：A/B 字母只能说明「哪份内容更新」，说不出「这是哪个版本」。
    /// tietu 就是典型——母库 0.6.0、workbuddy 0.6.1，光看字母只能猜。
    ///
    /// 覆盖率很低（48 个技能里只有 8 个声明了），所以**没声明不是错误**，
    /// 前端统一显示为 `v0`。
    pub version: Option<String>,
}

/// 版本号只接受这种形状：`1` / `1.2` / `1.2.3` / `1.2.3-beta.1`。
///
/// 不是洁癖——frontmatter 里 `version:` 后面偶尔会跟注释或引号，也可能被写成
/// 一段描述。宁可当作「没有版本号」（显示 v0），也不要把脏字符串塞进徽章
/// 把布局撑坏。
fn sanitize_version(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_matches(|c| c == '"' || c == '\'');
    // 截掉行尾注释（`1.2.3 # 备注`）
    let trimmed = trimmed.split('#').next().unwrap_or("").trim();
    if trimmed.is_empty() || trimmed.len() > 24 {
        return None;
    }
    let ok = trimmed
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || ch == '.' || ch == '-' || ch == '+' || ch == '_');
    if !ok || !trimmed.chars().next().is_some_and(|ch| ch.is_ascii_digit()) {
        return None;
    }
    Some(trimmed.to_string())
}

/// 从 `SKILL.md` 的 YAML frontmatter 里取 `version:`。
///
/// 只扫 frontmatter 区间（第一个 `---` 到第二个 `---`），不碰正文：
/// 正文里出现 `version: 2` 这类字样很常见（示例配置、代码块），
/// 全局搜索会误命中。
///
/// 两种写法都认，顶层优先：
///   1. 顶层 `version: 1.2.3`
///   2. `metadata:` 块下的第一层 `version: 1.2.3`
///
/// 第 2 种是 Agent Skills 生态里的常见约定——`metadata` 是规范里唯一的自定义
/// 字段，很多技能模板把版本号放这儿。早先实现把「所有缩进的 version」一律当成
/// 子对象丢弃，结果 30 个真实技能明明写了版本号却显示成「未声明」。
/// 但 `metadata` 之外的更深层（如 `config.version`）仍然忽略：那确实不是技能版本。
pub(crate) fn version_from_frontmatter(text: &str) -> Option<String> {
    let mut lines = text.lines();
    // 第一行必须是 `---`，否则不是 frontmatter
    if lines.next().map(str::trim) != Some("---") {
        return None;
    }

    let mut top_level: Option<String> = None;
    let mut metadata_version: Option<String> = None;
    let mut in_metadata = false;
    // `metadata:` 块内第一层子项的缩进量，用来挡住更深层的 version
    let mut metadata_child_indent: Option<usize> = None;

    for line in lines {
        let trimmed = line.trim();
        if trimmed == "---" {
            break;
        }
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }

        let indent = leading_spaces(line);

        if indent == 0 {
            // 顶层键：先离开 metadata 块
            in_metadata = false;
            metadata_child_indent = None;

            if trimmed == "metadata:" {
                in_metadata = true;
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix("version:") {
                if top_level.is_none() {
                    top_level = sanitize_version(rest);
                }
            }
            continue;
        }

        if !in_metadata {
            continue;
        }

        // 只认 metadata 的第一层子项，更深的缩进不是技能版本
        if let Some(expected) = metadata_child_indent {
            if expected != indent {
                continue;
            }
        } else {
            metadata_child_indent = Some(indent);
        }
        if let Some(rest) = trimmed.strip_prefix("version:") {
            if metadata_version.is_none() {
                metadata_version = sanitize_version(rest);
            }
        }
    }

    top_level.or(metadata_version)
}

/// 从 `manifest.json` 里取顶层 `version`。
///
/// 必须真正解析 JSON，不能靠逐行扫描：`{"version": "0.6.0"}` 这种单行紧凑
/// 格式在任何行里都不以 `"version"` 开头，行扫描会静默返回 None，然后悄悄
/// 退回 `SKILL.md` 的版本号——版本号看起来「读到了」，其实读的是另一份文件。
/// 这类静默降级比直接报错更难发现。
///
/// 解析成功后 `serde_json` 可能把数字版本（`"version": 2`）给出 NonString，
/// 此时再转成字符串交给 `sanitize_version` 校验，而不是直接丢弃。
fn version_from_manifest(text: &str) -> Option<String> {
    match serde_json::from_str::<serde_json::Value>(text) {
        // 解析成功就以顶层 `version` 为准：没有就是没有，**不再走兜底扫描**，
        // 否则会把嵌套层（如 `metadata.version`）误当成技能版本号。
        Ok(value) => match value.get("version") {
            Some(serde_json::Value::String(raw)) => sanitize_version(raw),
            // `"version": 2` 这类数字写法也接受
            Some(serde_json::Value::Number(raw)) => sanitize_version(&raw.to_string()),
            _ => None,
        },
        // 带注释/尾逗号的 manifest 不是合法 JSON。此时退回行扫描，至少能救回
        // 「键独占一行」的常见缩进写法。
        Err(_) => {
            for line in text.lines() {
                let trimmed = line.trim();
                let Some(rest) = trimmed.strip_prefix("\"version\"") else {
                    continue;
                };
                let Some((_, rest)) = rest.split_once(':') else {
                    continue;
                };
                let value = rest.trim().trim_end_matches(',');
                if let Some(version) = sanitize_version(value) {
                    return Some(version);
                }
            }
            None
        }
    }
}

/// 读技能声明的版本号。`manifest.json` 优先于 `SKILL.md`：
/// manifest 是显式的发布元数据，frontmatter 更像是顺手写的。
fn read_skill_version(skill_root: &Path) -> Option<String> {
    const MAX_BYTES: u64 = 32 * 1024;

    let manifest = skill_root.join("manifest.json");
    if let Ok(bytes) = read_bounded_regular_file(skill_root, &manifest, MAX_BYTES, "manifest.json")
    {
        if let Ok(text) = std::str::from_utf8(&bytes) {
            if let Some(version) = version_from_manifest(text) {
                return Some(version);
            }
        }
    }

    let skill_md = skill_root.join("SKILL.md");
    if let Ok(bytes) = read_bounded_regular_file(skill_root, &skill_md, MAX_BYTES, "SKILL.md") {
        if let Ok(text) = std::str::from_utf8(&bytes) {
            if let Some(version) = version_from_frontmatter(text) {
                return Some(version);
            }
        }
    }

    None
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct InterfaceFields {
    icon_small: Option<String>,
    icon_large: Option<String>,
    brand_color: Option<String>,
}

/// Read optional UI metadata from a Skill's standard `agents/openai.yaml`.
///
/// Invalid or unsafe cosmetic metadata never makes the Skill itself unusable.
/// Paths are resolved within the Skill root, converted to bounded data URLs,
/// and never exposed to the webview as arbitrary local filesystem paths.
pub fn read_skill_ui_metadata(skill_root: &Path) -> SkillUiMetadata {
    match try_read_skill_ui_metadata(skill_root) {
        Ok(metadata) => metadata,
        Err(err) => {
            let skill_label = skill_root
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("<unknown>");
            log::warn!("ignored invalid UI metadata for Skill {skill_label}: {err:#}");
            // icon 之类的元数据坏了不该连版本号一起丢掉：版本号来自另外两个
            // 文件，与出错的 openai.yaml 无关，单独再读一次。
            SkillUiMetadata {
                version: read_skill_version(skill_root),
                ..Default::default()
            }
        }
    }
}

fn try_read_skill_ui_metadata(skill_root: &Path) -> Result<SkillUiMetadata> {
    // 版本号与 icon/brand_color 的来源完全无关：它来自 manifest.json 或
    // SKILL.md，而 icon 来自 agents/openai.yaml。后者绝大多数技能都没有，
    // 所以**不能**在没有 openai.yaml 时直接返回 default，否则版本号永远读不到。
    let version = read_skill_version(skill_root);

    let metadata_path = skill_root.join("agents").join("openai.yaml");
    let text_bytes = match read_bounded_regular_file(
        skill_root,
        &metadata_path,
        MAX_OPENAI_YAML_BYTES,
        "agents/openai.yaml",
    ) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(SkillUiMetadata {
                version,
                ..Default::default()
            })
        }
        Err(err) => return Err(err).context("read agents/openai.yaml"),
    };
    let text = std::str::from_utf8(&text_bytes).context("agents/openai.yaml is not UTF-8")?;
    let fields = parse_interface_fields(text);
    let icon_data_url = [fields.icon_small.as_deref(), fields.icon_large.as_deref()]
        .into_iter()
        .flatten()
        .find_map(|path| match read_icon_data_url(skill_root, path) {
            Ok(data_url) => Some(data_url),
            Err(err) => {
                log::warn!("ignored invalid Skill icon reference: {err:#}");
                None
            }
        });

    Ok(SkillUiMetadata {
        icon_data_url,
        brand_color: fields.brand_color.filter(|color| is_brand_color(color)),
        version,
    })
}

fn parse_interface_fields(text: &str) -> InterfaceFields {
    let lines: Vec<&str> = text.lines().collect();
    let Some(interface_index) = lines.iter().position(|line| {
        let trimmed = line.trim();
        leading_spaces(line) == 0
            && trimmed
                .strip_prefix("interface:")
                .is_some_and(|tail| tail.trim().is_empty() || tail.trim().starts_with('#'))
    }) else {
        return InterfaceFields::default();
    };

    let section: Vec<&str> = lines
        .iter()
        .skip(interface_index + 1)
        .copied()
        .take_while(|line| {
            let trimmed = line.trim();
            trimmed.is_empty() || trimmed.starts_with('#') || leading_spaces(line) > 0
        })
        .collect();
    let Some(field_indent) = section
        .iter()
        .filter(|line| {
            let trimmed = line.trim();
            !trimmed.is_empty() && !trimmed.starts_with('#') && trimmed.contains(':')
        })
        .map(|line| leading_spaces(line))
        .min()
    else {
        return InterfaceFields::default();
    };

    let mut fields = InterfaceFields::default();
    for line in section {
        if leading_spaces(line) != field_indent {
            continue;
        }
        let trimmed = line.trim();
        let Some((key, raw_value)) = trimmed.split_once(':') else {
            continue;
        };
        let value = parse_yaml_scalar(raw_value);
        match key.trim() {
            "icon_small" => fields.icon_small = value,
            "icon_large" => fields.icon_large = value,
            "brand_color" => fields.brand_color = value,
            _ => {}
        }
    }
    fields
}

fn leading_spaces(line: &str) -> usize {
    line.as_bytes()
        .iter()
        .take_while(|byte| **byte == b' ')
        .count()
}

fn parse_yaml_scalar(raw_value: &str) -> Option<String> {
    let value = strip_inline_comment(raw_value).trim();
    if value.is_empty() || matches!(value, "null" | "Null" | "NULL" | "~" | "|" | ">") {
        return None;
    }

    if value.starts_with('"') {
        return serde_json::from_str::<String>(value).ok();
    }
    if value.starts_with('\'') {
        if value.len() < 2 || !value.ends_with('\'') {
            return None;
        }
        return Some(value[1..value.len() - 1].replace("''", "'"));
    }
    Some(value.to_string())
}

fn strip_inline_comment(value: &str) -> &str {
    let mut single_quoted = false;
    let mut double_quoted = false;
    let mut escaped = false;
    for (index, ch) in value.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' && double_quoted {
            escaped = true;
            continue;
        }
        if ch == '\'' && !double_quoted {
            single_quoted = !single_quoted;
            continue;
        }
        if ch == '"' && !single_quoted {
            double_quoted = !double_quoted;
            continue;
        }
        if ch == '#' && !single_quoted && !double_quoted {
            return &value[..index];
        }
    }
    value
}

fn read_icon_data_url(skill_root: &Path, raw_path: &str) -> Result<String> {
    validate_relative_icon_path(raw_path)?;
    let candidate = skill_root.join(raw_path);
    let extension = candidate
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .context("Skill icon has no supported extension")?;
    let bytes = read_bounded_regular_file(skill_root, &candidate, MAX_ICON_BYTES, "Skill icon")
        .context("read Skill icon")?;
    let mime = validate_icon_bytes(&extension, &bytes)?;
    Ok(format!(
        "data:{mime};base64,{}",
        BASE64_STANDARD.encode(bytes)
    ))
}

/// Open and stream a file through a hard byte limit, then re-check the path and
/// file identity. The initial metadata length is only an early rejection; the
/// `take(limit + 1)` read is the actual resource boundary if a file grows or is
/// replaced while being read.
fn read_bounded_regular_file(
    skill_root: &Path,
    candidate: &Path,
    limit: u64,
    label: &str,
) -> std::io::Result<Vec<u8>> {
    let canonical_root = fs::canonicalize(skill_root)?;
    let before = fs::symlink_metadata(candidate)?;
    if before.file_type().is_symlink() || !before.is_file() {
        return Err(std::io::Error::other(format!(
            "{label} must be a regular non-symlink file"
        )));
    }
    if before.len() > limit {
        return Err(std::io::Error::other(format!(
            "{label} exceeds the size limit"
        )));
    }

    #[cfg(windows)]
    let initial_file = File::open(candidate)?;
    let canonical_before = fs::canonicalize(candidate)?;
    if !canonical_before.starts_with(&canonical_root) {
        return Err(std::io::Error::other(format!(
            "{label} resolves outside the Skill root"
        )));
    }

    let file = File::open(&canonical_before)?;
    let opened = file.metadata()?;
    if !opened.is_file() {
        return Err(std::io::Error::other(format!(
            "{label} is not a regular file"
        )));
    }
    #[cfg(unix)]
    if !same_file_identity(&before, &opened) {
        return Err(std::io::Error::other(format!(
            "{label} changed before it could be opened safely"
        )));
    }
    #[cfg(windows)]
    let opened_identity = {
        let initial_identity = windows_file_identity(&initial_file)?;
        let opened_identity = windows_file_identity(&file)?;
        if initial_identity != opened_identity {
            return Err(std::io::Error::other(format!(
                "{label} changed before it could be opened safely"
            )));
        }
        opened_identity
    };
    #[cfg(not(any(unix, windows)))]
    if !same_file_identity(&before, &opened) {
        return Err(std::io::Error::other(format!(
            "{label} changed before it could be opened safely"
        )));
    }

    let bytes = read_stream_bounded(file, limit, label)?;

    let after = fs::symlink_metadata(candidate)?;
    let canonical_after = fs::canonicalize(candidate)?;
    if after.file_type().is_symlink()
        || !after.is_file()
        || canonical_after != canonical_before
        || !canonical_after.starts_with(&canonical_root)
    {
        return Err(std::io::Error::other(format!(
            "{label} changed while it was being read"
        )));
    }
    #[cfg(unix)]
    if !same_file_identity(&opened, &after) {
        return Err(std::io::Error::other(format!(
            "{label} changed while it was being read"
        )));
    }
    #[cfg(windows)]
    {
        let after_file = File::open(candidate)?;
        if windows_file_identity(&after_file)? != opened_identity {
            return Err(std::io::Error::other(format!(
                "{label} changed while it was being read"
            )));
        }
    }
    #[cfg(not(any(unix, windows)))]
    if !same_file_identity(&opened, &after) {
        return Err(std::io::Error::other(format!(
            "{label} changed while it was being read"
        )));
    }

    Ok(bytes)
}

fn read_stream_bounded(reader: impl Read, limit: u64, label: &str) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(std::io::Error::other(format!(
            "{label} exceeds the size limit"
        )));
    }
    Ok(bytes)
}

#[cfg(unix)]
fn same_file_identity(left: &Metadata, right: &Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    left.dev() == right.dev() && left.ino() == right.ino()
}

#[cfg(windows)]
fn windows_file_identity(file: &File) -> std::io::Result<same_file::Handle> {
    same_file::Handle::from_file(file.try_clone()?)
}

#[cfg(not(any(unix, windows)))]
fn same_file_identity(left: &Metadata, right: &Metadata) -> bool {
    left.len() == right.len()
        && left.file_type() == right.file_type()
        && left.modified().ok() == right.modified().ok()
}

fn validate_relative_icon_path(raw_path: &str) -> Result<()> {
    if raw_path.is_empty()
        || raw_path != raw_path.trim()
        || raw_path.contains('\\')
        || raw_path.contains(':')
        || raw_path.chars().any(char::is_control)
        || raw_path.contains("://")
    {
        bail!("Skill icon path must be a clean relative path");
    }

    let path = Path::new(raw_path);
    if path.is_absolute() {
        bail!("Skill icon path must be relative");
    }
    for component in path.components() {
        match component {
            Component::Normal(_) | Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                bail!("Skill icon path contains an unsafe component")
            }
        }
    }
    Ok(())
}

fn validate_icon_bytes(extension: &str, bytes: &[u8]) -> Result<&'static str> {
    match extension {
        "png" => {
            validate_raster_dimensions(parse_png_dimensions(bytes)?)?;
            Ok("image/png")
        }
        "jpg" | "jpeg" => {
            validate_raster_dimensions(parse_jpeg_dimensions(bytes)?)?;
            Ok("image/jpeg")
        }
        "webp" => {
            validate_raster_dimensions(parse_webp_dimensions(bytes)?)?;
            Ok("image/webp")
        }
        "svg" => {
            validate_svg(bytes)?;
            Ok("image/svg+xml")
        }
        _ => bail!("Skill icon extension and file signature do not match"),
    }
}

fn validate_raster_dimensions((width, height): (u32, u32)) -> Result<()> {
    if width == 0 || height == 0 {
        bail!("Skill raster icon has invalid dimensions");
    }
    if width > MAX_RASTER_DIMENSION || height > MAX_RASTER_DIMENSION {
        bail!("Skill raster icon dimensions exceed the limit");
    }
    if u64::from(width) * u64::from(height) > MAX_RASTER_PIXELS {
        bail!("Skill raster icon pixel count exceeds the limit");
    }
    Ok(())
}

fn parse_png_dimensions(bytes: &[u8]) -> Result<(u32, u32)> {
    if bytes.len() < 24
        || !bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        || &bytes[12..16] != b"IHDR"
        || u32::from_be_bytes(bytes[8..12].try_into().unwrap()) != 13
    {
        bail!("Skill PNG has an invalid header");
    }
    Ok((
        u32::from_be_bytes(bytes[16..20].try_into().unwrap()),
        u32::from_be_bytes(bytes[20..24].try_into().unwrap()),
    ))
}

fn parse_jpeg_dimensions(bytes: &[u8]) -> Result<(u32, u32)> {
    if bytes.len() < 4 || !bytes.starts_with(&[0xff, 0xd8]) {
        bail!("Skill JPEG has an invalid header");
    }

    let mut cursor = 2usize;
    while cursor < bytes.len() {
        while cursor < bytes.len() && bytes[cursor] == 0xff {
            cursor += 1;
        }
        if cursor >= bytes.len() {
            break;
        }
        let marker = bytes[cursor];
        cursor += 1;
        if marker == 0x00 || marker == 0xd8 || marker == 0xd9 || marker == 0x01 {
            continue;
        }
        if (0xd0..=0xd7).contains(&marker) {
            continue;
        }
        if cursor + 2 > bytes.len() {
            break;
        }
        let segment_len = usize::from(u16::from_be_bytes([bytes[cursor], bytes[cursor + 1]]));
        if segment_len < 2
            || match cursor.checked_add(segment_len) {
                Some(end) => end > bytes.len(),
                None => true,
            }
        {
            bail!("Skill JPEG contains an invalid segment");
        }

        if matches!(
            marker,
            0xc0 | 0xc1
                | 0xc2
                | 0xc3
                | 0xc5
                | 0xc6
                | 0xc7
                | 0xc9
                | 0xca
                | 0xcb
                | 0xcd
                | 0xce
                | 0xcf
        ) {
            if segment_len < 7 {
                bail!("Skill JPEG has an invalid frame header");
            }
            let height = u32::from(u16::from_be_bytes([bytes[cursor + 3], bytes[cursor + 4]]));
            let width = u32::from(u16::from_be_bytes([bytes[cursor + 5], bytes[cursor + 6]]));
            return Ok((width, height));
        }
        if marker == 0xda {
            break;
        }
        cursor += segment_len;
    }

    bail!("Skill JPEG has no supported frame dimensions")
}

fn parse_webp_dimensions(bytes: &[u8]) -> Result<(u32, u32)> {
    if bytes.len() < 20 || !bytes.starts_with(b"RIFF") || &bytes[8..12] != b"WEBP" {
        bail!("Skill WebP has an invalid header");
    }
    let riff_size = usize::try_from(u32::from_le_bytes(bytes[4..8].try_into().unwrap()))
        .context("Skill WebP RIFF size is invalid")?;
    if riff_size.checked_add(8) != Some(bytes.len()) {
        bail!("Skill WebP RIFF size does not match the file");
    }

    let mut cursor = 12usize;
    let mut dimensions = None;
    while cursor + 8 <= bytes.len() {
        let chunk_type = &bytes[cursor..cursor + 4];
        let chunk_size = usize::try_from(u32::from_le_bytes(
            bytes[cursor + 4..cursor + 8].try_into().unwrap(),
        ))
        .context("Skill WebP chunk size is invalid")?;
        let payload_start = cursor + 8;
        let payload_end = payload_start
            .checked_add(chunk_size)
            .context("Skill WebP chunk size overflow")?;
        if payload_end > bytes.len() {
            bail!("Skill WebP contains a truncated chunk");
        }
        let payload = &bytes[payload_start..payload_end];

        match chunk_type {
            b"VP8X" if payload.len() >= 10 => {
                if payload[0] & 0b0000_0010 != 0 {
                    bail!("animated Skill WebP icons are not supported");
                }
                let width = 1 + u32::from_le_bytes([payload[4], payload[5], payload[6], 0]);
                let height = 1 + u32::from_le_bytes([payload[7], payload[8], payload[9], 0]);
                dimensions.get_or_insert((width, height));
            }
            b"VP8L" if payload.len() >= 5 && payload[0] == 0x2f => {
                let bits = u32::from_le_bytes([payload[1], payload[2], payload[3], payload[4]]);
                dimensions.get_or_insert(((bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1));
            }
            b"VP8 " if payload.len() >= 10 && payload[3..6] == [0x9d, 0x01, 0x2a] => {
                let width = u32::from(u16::from_le_bytes([payload[6], payload[7]]) & 0x3fff);
                let height = u32::from(u16::from_le_bytes([payload[8], payload[9]]) & 0x3fff);
                dimensions.get_or_insert((width, height));
            }
            b"ANIM" | b"ANMF" => bail!("animated Skill WebP icons are not supported"),
            _ => {}
        }

        cursor = payload_end + (chunk_size & 1);
    }

    dimensions.context("Skill WebP has no supported image dimensions")
}

fn validate_svg(bytes: &[u8]) -> Result<()> {
    let svg = std::str::from_utf8(bytes).context("Skill SVG is not UTF-8")?;
    let svg = svg.trim_start_matches('\u{feff}');
    let mut reader = Reader::from_str(svg);
    reader.config_mut().check_end_names = true;
    reader.config_mut().allow_unmatched_ends = false;

    let mut stack: Vec<Vec<u8>> = Vec::new();
    let mut saw_root = false;
    let mut root_closed = false;
    loop {
        match reader.read_event().context("parse Skill SVG XML")? {
            Event::Start(element) => {
                validate_svg_start(&reader, &element, stack.is_empty(), saw_root, root_closed)?;
                if stack.is_empty() {
                    saw_root = true;
                }
                stack.push(element.name().as_ref().to_vec());
            }
            Event::Empty(element) => {
                validate_svg_start(&reader, &element, stack.is_empty(), saw_root, root_closed)?;
                if stack.is_empty() {
                    saw_root = true;
                    root_closed = true;
                }
            }
            Event::End(element) => {
                let Some(expected) = stack.pop() else {
                    bail!("Skill SVG contains an unmatched closing element");
                };
                if expected.as_slice() != element.name().as_ref() {
                    bail!("Skill SVG contains mismatched elements");
                }
                if stack.is_empty() {
                    root_closed = true;
                }
            }
            Event::Text(text) => {
                let decoded = text.decode().context("decode Skill SVG text")?;
                let unescaped =
                    quick_xml::escape::unescape(&decoded).context("unescape Skill SVG text")?;
                let text_allowed = stack
                    .last()
                    .is_some_and(|name| name.as_slice() == b"title" || name.as_slice() == b"desc");
                if !unescaped.trim().is_empty() && !text_allowed {
                    bail!("Skill SVG contains unsupported text content");
                }
            }
            Event::Decl(_) if !saw_root && stack.is_empty() => {}
            Event::Comment(_) => {}
            Event::Eof => break,
            Event::DocType(_)
            | Event::PI(_)
            | Event::CData(_)
            | Event::GeneralRef(_)
            | Event::Decl(_) => bail!("Skill SVG contains unsupported XML content"),
        }
    }

    if !saw_root || !root_closed || !stack.is_empty() {
        bail!("Skill SVG has no complete svg root");
    }
    Ok(())
}

fn validate_svg_start(
    reader: &Reader<&[u8]>,
    element: &BytesStart<'_>,
    top_level: bool,
    saw_root: bool,
    root_closed: bool,
) -> Result<()> {
    let element_name = element.name();
    let name = std::str::from_utf8(element_name.as_ref())
        .context("Skill SVG element name is not UTF-8")?;
    if top_level && (!name.eq("svg") || saw_root || root_closed) {
        bail!("Skill SVG must contain exactly one svg root");
    }
    if !is_allowed_svg_element(name) {
        bail!("Skill SVG element is not allowed: {name}");
    }

    for attribute in element.attributes().with_checks(true) {
        let attribute = attribute.context("parse Skill SVG attribute")?;
        let key = std::str::from_utf8(attribute.key.as_ref())
            .context("Skill SVG attribute name is not UTF-8")?;
        if key.to_ascii_lowercase().starts_with("on") || !is_allowed_svg_attribute(key) {
            bail!("Skill SVG attribute is not allowed: {key}");
        }
        let value = attribute
            .decode_and_unescape_value(reader.decoder())
            .context("decode Skill SVG attribute")?;
        validate_svg_attribute_value(key, &value)?;
    }
    Ok(())
}

fn is_allowed_svg_element(name: &str) -> bool {
    matches!(
        name,
        "svg"
            | "g"
            | "path"
            | "rect"
            | "circle"
            | "ellipse"
            | "line"
            | "polyline"
            | "polygon"
            | "defs"
            | "clipPath"
            | "mask"
            | "linearGradient"
            | "radialGradient"
            | "stop"
            | "title"
            | "desc"
    )
}

fn is_allowed_svg_attribute(name: &str) -> bool {
    matches!(
        name,
        "xmlns"
            | "version"
            | "id"
            | "viewBox"
            | "preserveAspectRatio"
            | "x"
            | "y"
            | "x1"
            | "y1"
            | "x2"
            | "y2"
            | "cx"
            | "cy"
            | "r"
            | "rx"
            | "ry"
            | "width"
            | "height"
            | "d"
            | "points"
            | "transform"
            | "fill"
            | "fill-opacity"
            | "fill-rule"
            | "stroke"
            | "stroke-width"
            | "stroke-linecap"
            | "stroke-linejoin"
            | "stroke-miterlimit"
            | "stroke-dasharray"
            | "stroke-dashoffset"
            | "stroke-opacity"
            | "opacity"
            | "clip-path"
            | "clip-rule"
            | "mask"
            | "maskUnits"
            | "maskContentUnits"
            | "gradientUnits"
            | "gradientTransform"
            | "spreadMethod"
            | "fx"
            | "fy"
            | "fr"
            | "offset"
            | "stop-color"
            | "stop-opacity"
            | "aria-hidden"
            | "aria-label"
            | "role"
            | "focusable"
            | "shape-rendering"
            | "vector-effect"
    )
}

fn validate_svg_attribute_value(name: &str, value: &str) -> Result<()> {
    if value
        .chars()
        .any(|character| character.is_control() && !matches!(character, '\t' | '\n' | '\r'))
    {
        bail!("Skill SVG attribute contains control characters");
    }
    if value.contains('\\') {
        bail!("Skill SVG attribute contains an unsupported escape");
    }
    if name == "xmlns" {
        if value != "http://www.w3.org/2000/svg" {
            bail!("Skill SVG namespace is not allowed");
        }
        return Ok(());
    }

    let normalized = value.trim().to_ascii_lowercase();
    if normalized.contains("javascript:")
        || normalized.contains("data:")
        || normalized.contains("file:")
        || normalized.contains("http:")
        || normalized.contains("https:")
        || normalized.starts_with("//")
    {
        bail!("Skill SVG contains a non-local reference");
    }

    if normalized.contains("url")
        && (!matches!(name, "fill" | "stroke" | "clip-path" | "mask")
            || !is_local_fragment_url(&normalized))
    {
        bail!("Skill SVG contains an unsafe URL reference");
    }
    Ok(())
}

fn is_local_fragment_url(value: &str) -> bool {
    let Some(fragment) = value
        .strip_prefix("url(#")
        .and_then(|value| value.strip_suffix(')'))
    else {
        return false;
    };
    !fragment.is_empty()
        && fragment
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.' | b':'))
}

fn is_brand_color(color: &str) -> bool {
    color.len() == 7
        && color.starts_with('#')
        && color.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn write_skill(root: &Path, yaml: &str) {
        fs::create_dir_all(root.join("agents")).unwrap();
        fs::create_dir_all(root.join("assets")).unwrap();
        fs::write(root.join("agents/openai.yaml"), yaml).unwrap();
    }

    fn png_header(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR".to_vec();
        bytes.extend_from_slice(&width.to_be_bytes());
        bytes.extend_from_slice(&height.to_be_bytes());
        bytes
    }

    #[test]
    fn reads_standard_small_icon_and_brand_color() {
        let dir = tempfile::tempdir().unwrap();
        write_skill(
            dir.path(),
            "interface:\n  display_name: \"Example\"\n  icon_small: \"./assets/icon.svg\"\n  icon_large: \"./assets/large.png\"\n  brand_color: \"#3B82F6\"\n",
        );
        fs::write(
            dir.path().join("assets/icon.svg"),
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 1 1\"><path d=\"M0 0\"/></svg>",
        )
        .unwrap();

        let metadata = read_skill_ui_metadata(dir.path());
        assert!(metadata
            .icon_data_url
            .as_deref()
            .unwrap()
            .starts_with("data:image/svg+xml;base64,"));
        assert_eq!(metadata.brand_color.as_deref(), Some("#3B82F6"));
    }

    #[test]
    fn falls_back_to_large_icon_when_small_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        write_skill(
            dir.path(),
            "interface:\n    icon_small: './assets/missing.svg'\n    icon_large: './assets/large.png' # fallback\n",
        );
        fs::write(dir.path().join("assets/large.png"), png_header(256, 256)).unwrap();

        let metadata = read_skill_ui_metadata(dir.path());
        assert!(metadata
            .icon_data_url
            .as_deref()
            .unwrap()
            .starts_with("data:image/png;base64,"));
    }

    #[test]
    fn falls_back_to_large_icon_when_small_svg_is_unsafe() {
        let dir = tempfile::tempdir().unwrap();
        write_skill(
            dir.path(),
            "interface:\n  icon_small: './assets/unsafe.svg'\n  icon_large: './assets/large.svg'\n",
        );
        fs::write(
            dir.path().join("assets/unsafe.svg"),
            "<svg xmlns=\"http://www.w3.org/2000/svg\"><script/></svg>",
        )
        .unwrap();
        fs::write(
            dir.path().join("assets/large.svg"),
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 1 1\"><path d=\"M0 0\"/></svg>",
        )
        .unwrap();

        let metadata = read_skill_ui_metadata(dir.path());
        assert!(metadata
            .icon_data_url
            .as_deref()
            .unwrap()
            .starts_with("data:image/svg+xml;base64,"));
    }

    #[test]
    fn rejects_path_traversal_without_exposing_a_file() {
        let parent = tempfile::tempdir().unwrap();
        let root = parent.path().join("skill");
        write_skill(
            &root,
            "interface:\n  icon_small: \"../secret.png\"\n  brand_color: \"#abcdef\"\n",
        );
        fs::write(parent.path().join("secret.png"), b"\x89PNG\r\n\x1a\nsecret").unwrap();

        let metadata = read_skill_ui_metadata(&root);
        assert!(metadata.icon_data_url.is_none());
        assert_eq!(metadata.brand_color.as_deref(), Some("#abcdef"));
    }

    #[test]
    fn rejects_urls_and_windows_drive_paths() {
        for path in [
            "https://example.com/icon.png",
            "data:image/png;base64,AA==",
            "C:/Users/example/icon.png",
            r"\\server\share\icon.png",
        ] {
            assert!(
                validate_relative_icon_path(path).is_err(),
                "accepted {path}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinked_icon_even_when_it_points_inside_the_skill() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        write_skill(
            dir.path(),
            "interface:\n  icon_small: \"./assets/icon.svg\"\n",
        );
        fs::write(
            dir.path().join("assets/real.svg"),
            "<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>",
        )
        .unwrap();
        symlink("real.svg", dir.path().join("assets/icon.svg")).unwrap();

        assert!(read_skill_ui_metadata(dir.path()).icon_data_url.is_none());
    }

    #[test]
    fn rejects_active_svg_content() {
        let dir = tempfile::tempdir().unwrap();
        write_skill(
            dir.path(),
            "interface:\n  icon_small: \"./assets/icon.svg\"\n",
        );
        fs::write(
            dir.path().join("assets/icon.svg"),
            "<svg xmlns=\"http://www.w3.org/2000/svg\"><script>alert(1)</script></svg>",
        )
        .unwrap();

        assert!(read_skill_ui_metadata(dir.path()).icon_data_url.is_none());
    }

    #[test]
    fn rejects_svg_animation_and_reference_elements() {
        for element in [
            "<animate attributeName=\"opacity\"/>",
            "<set attributeName=\"fill\" to=\"red\"/>",
            "<use href=\"#shape\"/>",
            "<image href=\"icon.png\"/>",
            "<foreignObject/>",
        ] {
            let svg = format!(
                "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 1 1\">{element}</svg>"
            );
            assert!(validate_svg(svg.as_bytes()).is_err(), "accepted {element}");
        }
    }

    #[test]
    fn rejects_numeric_character_and_external_url_references() {
        for svg in [
            "<svg xmlns=\"http://www.w3.org/2000/svg\"><use href=\"&#106;avascript:alert(1)\"/></svg>",
            "<svg xmlns=\"http://www.w3.org/2000/svg\"><path fill=\"url(&#104;ttps://example.com/a.svg#x)\" d=\"M0 0\"/></svg>",
            "<svg xmlns=\"http://www.w3.org/2000/svg\"><path fill=\"url(//example.com/a.svg#x)\" d=\"M0 0\"/></svg>",
            r#"<svg xmlns="http://www.w3.org/2000/svg"><path fill="u\72l(https://example.com/a.svg#x)" d="M0 0"/></svg>"#,
            "<svg xmlns=\"http://www.w3.org/2000/svg\"><path style=\"fill:url(#x)\" d=\"M0 0\"/></svg>",
        ] {
            assert!(validate_svg(svg.as_bytes()).is_err(), "accepted {svg}");
        }
    }

    #[test]
    fn permits_static_svg_with_local_gradient_reference() {
        let svg = concat!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 10 10\" aria-hidden=\"true\">",
            "<defs><linearGradient id=\"paint\"><stop offset=\"0\" stop-color=\"#fff\"/>",
            "</linearGradient></defs><path fill=\"url(#paint)\" d=\"M0 0h10v10z\"/></svg>"
        );
        validate_svg(svg.as_bytes()).unwrap();
    }

    #[test]
    fn rejects_dtd_entities_and_stylesheets() {
        for svg in [
            "<!DOCTYPE svg [<!ENTITY xxe SYSTEM \"file:///etc/passwd\">]><svg>&xxe;</svg>",
            "<?xml-stylesheet href=\"https://example.com/a.css\"?><svg/>",
        ] {
            assert!(validate_svg(svg.as_bytes()).is_err(), "accepted {svg}");
        }
    }

    #[test]
    fn stream_limit_rejects_more_bytes_even_without_metadata_size_check() {
        let input = vec![b'x'; 17];
        let error = read_stream_bounded(Cursor::new(input), 16, "test input").unwrap_err();
        assert!(error.to_string().contains("exceeds the size limit"));
        assert_eq!(
            read_stream_bounded(Cursor::new(vec![b'x'; 16]), 16, "test input")
                .unwrap()
                .len(),
            16
        );
    }

    #[test]
    fn rejects_oversized_metadata_and_icon_files() {
        let dir = tempfile::tempdir().unwrap();
        write_skill(
            dir.path(),
            &format!(
                "interface:\n  icon_small: './assets/icon.svg'\n#{}",
                "x".repeat(MAX_OPENAI_YAML_BYTES as usize)
            ),
        );
        assert_eq!(
            read_skill_ui_metadata(dir.path()),
            SkillUiMetadata::default()
        );

        fs::write(
            dir.path().join("agents/openai.yaml"),
            "interface:\n  icon_small: './assets/icon.svg'\n",
        )
        .unwrap();
        let mut icon = b"<svg xmlns=\"http://www.w3.org/2000/svg\">".to_vec();
        icon.extend(std::iter::repeat_n(b' ', MAX_ICON_BYTES as usize));
        icon.extend_from_slice(b"</svg>");
        fs::write(dir.path().join("assets/icon.svg"), icon).unwrap();
        assert!(read_skill_ui_metadata(dir.path()).icon_data_url.is_none());
    }

    #[test]
    fn rejects_giant_raster_dimensions() {
        assert!(validate_icon_bytes("png", &png_header(512, 512)).is_ok());
        assert!(validate_icon_bytes("png", &png_header(513, 512)).is_err());
        assert!(validate_icon_bytes("png", &png_header(512, 513)).is_err());
    }

    #[test]
    fn parses_jpeg_and_webp_dimensions_before_accepting() {
        let jpeg = [
            0xff, 0xd8, 0xff, 0xc0, 0x00, 0x07, 0x08, 0x01, 0x00, 0x02, 0x00,
        ];
        assert_eq!(parse_jpeg_dimensions(&jpeg).unwrap(), (512, 256));

        let mut webp = b"RIFF\0\0\0\0WEBPVP8X\x0a\0\0\0".to_vec();
        webp.extend_from_slice(&[0, 0, 0, 0, 0xff, 0x00, 0x00, 0xff, 0x00, 0x00]);
        let riff_size = u32::try_from(webp.len() - 8).unwrap();
        webp[4..8].copy_from_slice(&riff_size.to_le_bytes());
        assert_eq!(parse_webp_dimensions(&webp).unwrap(), (256, 256));
    }

    #[test]
    fn ignores_nested_keys_and_invalid_brand_color() {
        let fields = parse_interface_fields(
            "interface:\n  nested:\n    icon_small: \"./wrong.svg\"\n  brand_color: \"red\"\n",
        );
        assert!(fields.icon_small.is_none());
        assert!(!is_brand_color(fields.brand_color.as_deref().unwrap()));
    }

    // ---- 版本号 ----

    #[test]
    fn reads_version_from_skill_md_frontmatter() {
        // 真实样本：browser-use 的 frontmatter
        let text = "---\nname: browser-use\nauthor: antigravity\nversion: 1.2.0\n---\n\n# 正文\n";
        assert_eq!(version_from_frontmatter(text), Some("1.2.0".to_string()));
    }

    #[test]
    fn reads_version_from_manifest() {
        // 真实样本：tietu-track-positioning 的 manifest.json
        let text = "{\n  \"code\": \"tietu-track-positioning\",\n  \"version\": \"0.6.0\",\n  \"type\": \"skill\"\n}\n";
        assert_eq!(version_from_manifest(text), Some("0.6.0".to_string()));
    }

    #[test]
    fn reads_version_from_compact_manifest() {
        // 回归防线：早期实现逐行找行首 `"version"`，单行紧凑 JSON 里该键
        // 从不在行首，于是静默返回 None 并退回 SKILL.md 的版本号。
        assert_eq!(
            version_from_manifest("{\"version\": \"0.6.1\"}"),
            Some("0.6.1".to_string())
        );
        // 键顺序无关
        assert_eq!(
            version_from_manifest("{\"type\":\"skill\",\"version\":\"1.2.0\"}"),
            Some("1.2.0".to_string())
        );
    }

    #[test]
    fn reads_numeric_version_from_manifest() {
        assert_eq!(
            version_from_manifest("{\"version\": 2}"),
            Some("2".to_string())
        );
    }

    #[test]
    fn nested_manifest_version_is_ignored() {
        // 合法 JSON 但 version 在嵌套层 → 不是技能版本号。
        // 注意这里必须什么都不返回，不能退回行扫描把 9.9.9 捡回来。
        let text = "{\n  \"metadata\": {\n    \"version\": \"9.9.9\"\n  }\n}\n";
        assert_eq!(version_from_manifest(text), None);
    }

    #[test]
    fn manifest_version_wins_over_frontmatter() {
        let dir = tempfile::tempdir().unwrap();
        write_skill(dir.path(), "interface:\n  display_name: \"x\"\n");
        fs::write(dir.path().join("manifest.json"), "{\"version\": \"0.6.1\"}").unwrap();
        fs::write(
            dir.path().join("SKILL.md"),
            "---\nname: x\nversion: 0.6.0\n---\n",
        )
        .unwrap();
        assert_eq!(read_skill_version(dir.path()), Some("0.6.1".to_string()));
    }

    #[test]
    fn version_is_read_even_without_openai_yaml() {
        // 这是回归防线：48 个技能里只有 1 个有 agents/openai.yaml，
        // 早期实现会在该文件缺失时直接返回 default，导致版本号永远读不到。
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path()).unwrap();
        fs::write(
            dir.path().join("SKILL.md"),
            "---\nname: x\nversion: 2.5.4\n---\n",
        )
        .unwrap();
        let meta = read_skill_ui_metadata(dir.path());
        assert_eq!(meta.version, Some("2.5.4".to_string()));
    }

    #[test]
    fn no_version_yields_none() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path()).unwrap();
        fs::write(dir.path().join("SKILL.md"), "---\nname: x\n---\n").unwrap();
        assert_eq!(read_skill_version(dir.path()), None);
    }

    #[test]
    fn version_in_body_is_ignored() {
        // 正文里的 `version: 2` 不能当技能版本——只在 frontmatter 区间内找
        let text = "---\nname: x\n---\n\n## 配置\n\nversion: 2\n";
        assert_eq!(version_from_frontmatter(text), None);
    }

    #[test]
    fn metadata_version_is_read() {
        // metadata 是 Agent Skills 规范里唯一的自定义字段，把版本号放这儿很常见。
        // 早先实现把所有缩进的 version 一律丢弃，30 个真实技能因此显示成「未声明」。
        let text = "---\nname: x\nmetadata:\n  version: 9.9.9\n---\n";
        assert_eq!(version_from_frontmatter(text), Some("9.9.9".to_string()));
    }

    #[test]
    fn metadata_version_survives_other_metadata_keys() {
        // 版本号不一定是 metadata 的第一个子项
        let text =
            "---\nname: x\nmetadata:\n  author: leon\n  version: \"1.4.2\"\n  tags: [a, b]\n---\n";
        assert_eq!(version_from_frontmatter(text), Some("1.4.2".to_string()));
    }

    #[test]
    fn top_level_version_wins_over_metadata() {
        let text = "---\nname: x\nmetadata:\n  version: 9.9.9\nversion: 1.0.0\n---\n";
        assert_eq!(version_from_frontmatter(text), Some("1.0.0".to_string()));
    }

    #[test]
    fn version_deeper_than_metadata_is_ignored() {
        // config.version / metadata 的孙层都不是技能版本
        let text = "---\nname: x\nconfig:\n  version: 7.7.7\n---\n";
        assert_eq!(version_from_frontmatter(text), None);
        let text = "---\nname: x\nmetadata:\n  build:\n    version: 7.7.7\n---\n";
        assert_eq!(version_from_frontmatter(text), None);
    }

    #[test]
    fn metadata_block_ends_at_next_top_level_key() {
        // 顶层键之后的缩进内容不属于 metadata，不能误读
        let text = "---\nname: x\nmetadata:\n  author: leon\nconfig:\n  version: 3.3.3\n---\n";
        assert_eq!(version_from_frontmatter(text), None);
    }

    #[test]
    fn sanitizes_quotes_comments_and_junk() {
        assert_eq!(sanitize_version("\"1.2.3\""), Some("1.2.3".to_string()));
        assert_eq!(sanitize_version("'1.2.3'"), Some("1.2.3".to_string()));
        assert_eq!(sanitize_version("1.2.3 # 备注"), Some("1.2.3".to_string()));
        assert_eq!(
            sanitize_version("1.2.3-beta.1"),
            Some("1.2.3-beta.1".to_string())
        );
        // 不以数字开头、含空格、超长 → 一律当作没有版本号
        assert_eq!(sanitize_version("version"), None);
        assert_eq!(sanitize_version("beta"), None);
        assert_eq!(sanitize_version("1.2.3 说明文字"), None);
        assert_eq!(sanitize_version(""), None);
        assert_eq!(sanitize_version(&"1".repeat(30)), None);
    }
}
