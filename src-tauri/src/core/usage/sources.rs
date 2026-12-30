//! Read only the requested ROWID interval. Keep source identifiers and working
//! directories in memory for the caller's attribution and deduplication.
use super::{Record, Source};
use rusqlite::{Connection, Row};
use std::collections::{HashMap, HashSet};

mod command;
#[cfg(test)]
mod tests;

const ORCA: &str = r#"
    SELECT j.session_id, j.payload_json ->> '$.body.callId',
           j.payload_json ->> '$.observedAt',
           CASE WHEN json_type(j.payload_json,'$.body.input.id') IS NULL
                   AND json_type(j.payload_json,'$.body.input.name') = 'text'
                THEN j.payload_json ->> '$.body.input.name'
                WHEN json_type(j.payload_json,'$.body.input.id') = 'text'
                THEN j.payload_json ->> '$.body.input.id' END,
           j.payload_json ->> '$.body.state',
           CASE WHEN length(CAST(s.record_json AS BLOB)) <= 4194304 AND json_valid(s.record_json)
                THEN s.record_json ->> '$.launchDirectory' END,
           CASE WHEN length(CAST(s.record_json AS BLOB)) <= 4194304 AND json_valid(s.record_json)
                THEN s.record_json ->> '$.provider' END,
           CASE WHEN j.payload_json ->> '$.body.name' = 'skill'
                THEN substr(j.payload_json ->> '$.body.output.head', 1, 4096) END,
           CASE WHEN j.payload_json ->> '$.body.name' = 'skill'
                     AND length(j.output_blob) <= 1048576 THEN j.output_blob END,
           j.payload_json ->> '$.body.name',
           j.payload_json ->> '$.body.input.path',
           j.payload_json ->> '$.body.input.command',
           j.payload_json ->> '$.body.exitCode',
           json_type(j.payload_json, '$.isTest') = 'true'
             OR json_type(j.payload_json, '$.body.isTest') = 'true'
             OR json_type(j.payload_json, '$.body.test') = 'true'
             OR CASE WHEN length(CAST(s.record_json AS BLOB)) <= 4194304 AND json_valid(s.record_json)
                     THEN json_type(s.record_json, '$.isTest') = 'true'
                       OR json_type(s.record_json, '$.test') = 'true' END,
           j.payload_json ->> '$.body.input.name',
           CASE WHEN length(CAST(s.record_json AS BLOB)) <= 4194304 AND json_valid(s.record_json)
                THEN CASE WHEN json_type(s.record_json, '$.providerHandleChain') = 'array'
                          THEN s.record_json ->> '$.providerHandleChain' END END
    FROM journal_items j
    LEFT JOIN agent_session_records s ON s.session_id = j.session_id
    WHERE j.rowid > ?1 AND j.rowid <= ?2 AND j.kind = 'tool-call'
      AND CASE WHEN length(CAST(j.payload_json AS BLOB)) <= 4194304
                    AND json_valid(j.payload_json)
               THEN CASE j.payload_json ->> '$.body.name'
                   WHEN 'skill' THEN 1
                   WHEN 'read' THEN j.payload_json ->> '$.body.input.path' LIKE '%SKILL.md'
                   WHEN 'shell' THEN j.payload_json ->> '$.body.input.command' LIKE '%SKILL.md%'
               END END
    ORDER BY j.rowid
"#;

const OPENCODE: &str = r#"
    SELECT p.session_id, p.data ->> '$.callID',
           coalesce(p.data ->> '$.state.time.end', p.data ->> '$.state.time.start',
                    p.time_updated, p.time_created),
           p.data ->> '$.tool', p.data ->> '$.state.status', s.directory,
           p.data ->> '$.state.input.name', p.data ->> '$.state.input.filePath',
           p.data ->> '$.state.metadata.dir',
           p.data ->> '$.state.input.command', p.data ->> '$.state.metadata.exit',
           json_type(p.data, '$.isTest') = 'true' OR json_type(p.data, '$.state.isTest') = 'true'
             OR json_type(p.data, '$.state.test') = 'true',
           p.data ->> '$.state.metadata.name'
    FROM part p LEFT JOIN session s ON s.id = p.session_id
    WHERE p.rowid > ?1 AND p.rowid <= ?2
      AND CASE WHEN length(CAST(p.data AS BLOB)) <= 4194304 AND json_valid(p.data)
               THEN p.data ->> '$.type' = 'tool' AND CASE p.data ->> '$.tool'
                   WHEN 'skill' THEN 1
                   WHEN 'read' THEN p.data ->> '$.state.input.filePath' LIKE '%SKILL.md'
                   WHEN 'bash' THEN p.data ->> '$.state.input.command' LIKE '%SKILL.md%'
               END END
    ORDER BY p.rowid
"#;

const CODEX: &str = r#"
    SELECT thread_id, item_id, coalesce(completed_at_ms, started_at_ms, created_at_ms),
           item_json ->> '$.command', item_json ->> '$.cwd',
           item_type, item_json ->> '$.path',
           item_json ->> '$.commandActions',
           json_type(item_json, '$.isTest') = 'true' OR json_type(item_json, '$.test') = 'true'
    FROM thread_items
    WHERE rowid > ?1 AND rowid <= ?2 AND item_type IN ('commandExecution', 'fileRead')
      AND CASE WHEN length(CAST(item_json AS BLOB)) <= 4194304 AND json_valid(item_json)
               THEN item_json ->> '$.status' = 'completed'
                AND CASE WHEN item_type = 'fileRead' THEN json_type(item_json, '$.path') = 'text'
                         ELSE item_json ->> '$.exitCode' = 0
                          AND (item_json ->> '$.command' IS NULL OR
                               length(CAST(item_json ->> '$.command' AS BLOB)) <= 8192)
                          AND (instr(lower(item_json ->> '$.command'), 'skill.md') > 0
                               OR instr(lower(item_json ->> '$.commandActions'), 'skill.md') > 0)
                    END END
    ORDER BY rowid
"#;

pub(super) fn read(
    db: &Connection,
    source: Source,
    after: i64,
    through: i64,
) -> anyhow::Result<Vec<Record>> {
    let sql = match source {
        Source::Orca => ORCA,
        Source::OpenCode => OPENCODE,
        Source::Codex => CODEX,
    };
    let mut statement = db.prepare(sql)?;
    let mut rows = statement.query([after, through])?;
    let mut records: Vec<Record> = Vec::new();
    let mut positions: HashMap<String, usize> = HashMap::new();
    while let Some(row) = rows.next()? {
        for mut record in parse(row, source).unwrap_or_default() {
            // A bounded scan can contain thousands of unrelated shell calls.
            // Decode session handles only for actual Skill events.
            if let Some(provider) = record.engine.as_deref() {
                record.provider_session = provider_session(text(row, 15), provider);
            }
            if let Some(index) = positions.get(&record.key).copied() {
                let test = record.kind == "test" || records[index].kind == "test";
                if record.at >= records[index].at {
                    records[index] = record;
                }
                if test {
                    records[index].kind = "test";
                }
            } else {
                positions.insert(record.key.clone(), records.len());
                records.push(record);
            }
        }
    }
    Ok(records)
}

fn text<'a>(row: &'a Row<'_>, column: usize) -> Option<&'a str> {
    let value = row.get_ref(column).ok()?.as_str().ok()?;
    (!value.is_empty() && value.len() <= 8192 && !value.contains('\0')).then_some(value)
}

fn name(value: &str) -> Option<&str> {
    (value.len() <= 255 && crate::core::safe_fs::validate_skill_name(value).is_ok())
        .then_some(value)
}

fn parse(row: &Row<'_>, source: Source) -> Option<Vec<Record>> {
    let session = text(row, 0)?;
    let call = text(row, 1)?;
    let at = row.get::<_, i64>(2).ok()?;
    if at <= 0 || session.len() > 512 || call.len() > 512 {
        return None;
    }
    let mut record = Record {
        key: format!("{}:{session}{call}", session.len()),
        call: call.to_owned(),
        provider_session: (!matches!(source, Source::Orca)).then(|| session.to_owned()),
        name: String::new(),
        at,
        engine: None,
        directory: text(
            row,
            if matches!(source, Source::Codex) {
                4
            } else {
                5
            },
        )
        .map(str::to_owned),
        kind: "read",
        version: None,
        origin: "unknown",
    };
    let (tool, status, test_column) = match source {
        Source::Orca => (text(row, 9)?, text(row, 4)?, 13),
        Source::OpenCode => (text(row, 3)?, text(row, 4)?, 11),
        Source::Codex => (text(row, 5)?, "completed", 8),
    };
    let test = row.get::<_, bool>(test_column).unwrap_or(false);
    if matches!(source, Source::Orca) {
        record.engine = text(row, 6)
            .filter(|provider| matches!(*provider, "opencode2" | "codex" | "opencode"))
            .map(str::to_owned);
    }
    if tool == "skill" {
        let (requested, reported) = match source {
            Source::Orca => (text(row, 3)?, text(row, 14)),
            Source::OpenCode => (text(row, 6)?, text(row, 12)),
            Source::Codex => return None,
        };
        record.name = name(requested)?.to_owned();
        record.kind = outcome(status)?;
        if record.kind == "loaded" {
            if reported.is_some_and(|value| value != requested) {
                return None;
            }
            match source {
                Source::Orca => {
                    if let Some(head) = text(row, 7) {
                        markers(&mut record, head)?;
                    }
                    if record.version.is_none() || record.origin == "unknown" {
                        let blob = row.get_ref(8).ok().and_then(|value| value.as_blob().ok());
                        if let Some(output) = blob.and_then(super::decode_blob) {
                            markers(&mut record, &output)?;
                        }
                    }
                }
                Source::OpenCode => {
                    if let Some(dir) = text(row, 8) {
                        record.origin = loaded_origin(&record, dir)?;
                    }
                }
                Source::Codex => return None,
            }
        }
        if test {
            record.kind = "test";
        }
        return Some(vec![record]);
    }
    if status != "completed" {
        return None;
    }
    let paths = match (source, tool) {
        (Source::Orca, "read") => vec![text(row, 10)?],
        (Source::OpenCode, "read") => vec![text(row, 7)?],
        (Source::Codex, "fileRead") => vec![text(row, 6)?],
        (Source::Orca, "shell") if row.get::<_, i64>(12).ok()? == 0 => {
            command::read_paths(text(row, 11)?)
        }
        (Source::OpenCode, "bash") if row.get::<_, i64>(10).ok()? == 0 => {
            command::read_paths(text(row, 9)?)
        }
        (Source::Codex, "commandExecution") => {
            if let Some(command) = text(row, 3) {
                command::read_paths(command)
            } else {
                return structured_reads(row, record, test);
            }
        }
        _ => return None,
    };
    Some(read_records(record, paths, test))
}

// Reconnects can repeat the same handle. A switch or an incomplete chain
// cannot establish which native session produced a historical journal item.
fn provider_session(chain: Option<&str>, provider: &str) -> Option<String> {
    let handles = serde_json::from_str::<Vec<serde_json::Value>>(chain?).ok()?;
    let mut native = None;
    for entry in &handles {
        let handle = entry.get("handle")?;
        if handle.get("agent")?.as_str()? != provider {
            return None;
        }
        let id = handle.get("nativeId")?.as_str()?;
        if id.is_empty() || id.len() > 512 || id.contains('\0') || id.trim() != id {
            return None;
        }
        if native.is_some_and(|previous| previous != id) {
            return None;
        }
        native = Some(id);
    }
    native.map(str::to_owned)
}

fn structured_reads(row: &Row<'_>, record: Record, test: bool) -> Option<Vec<Record>> {
    // An explicit read action is evidence only when no command contradicts it.
    if !matches!(row.get_ref(3).ok()?, rusqlite::types::ValueRef::Null) {
        return None;
    }
    let actions = serde_json::from_str::<Vec<serde_json::Value>>(text(row, 7)?).ok()?;
    let paths = actions.iter().filter_map(|action| {
        if action.get("type")?.as_str()? != "read" {
            return None;
        }
        let path = action.get("path")?.as_str()?;
        if let Some(command) = action.get("command") {
            let reads = command::read_paths(command.as_str()?);
            if !reads
                .iter()
                .any(|operand| entry_name(operand) == entry_name(path))
            {
                return None;
            }
        }
        if action.get("name").is_some_and(|v| {
            !v.as_str()
                .is_some_and(|name| name.eq_ignore_ascii_case("SKILL.md"))
        }) {
            return None;
        }
        Some(path)
    });
    Some(read_records(record, paths, test))
}

fn read_records<'a>(
    record: Record,
    paths: impl IntoIterator<Item = &'a str>,
    test: bool,
) -> Vec<Record> {
    let mut seen = HashSet::new();
    let mut records = Vec::new();
    for path in paths {
        let Some(slug) = entry_name(path) else {
            continue;
        };
        if !seen.insert(slug.to_ascii_lowercase()) {
            continue;
        }
        let key = if records.is_empty() {
            record.key.clone()
        } else {
            format!("{}:{}:{}", record.key, slug.len(), slug)
        };
        records.push(Record {
            key,
            call: record.call.clone(),
            provider_session: record.provider_session.clone(),
            name: slug.to_owned(),
            at: record.at,
            engine: record.engine.clone(),
            directory: record.directory.clone(),
            kind: if test { "test" } else { "read" },
            version: None,
            origin: "unknown",
        });
    }
    records
}
fn outcome(status: &str) -> Option<&'static str> {
    match status {
        "completed" => Some("loaded"),
        "error" | "failed" => Some("failed"),
        _ => None,
    }
}

fn entry_name(path: &str) -> Option<&str> {
    if path.len() > 8192
        || path.contains(['\0', '*', '?', '[', ']'])
        || path.split(['/', '\\']).any(|p| p == "..")
    {
        return None;
    }
    let mut parts = path.rsplit(['/', '\\']);
    if !parts.next()?.eq_ignore_ascii_case("SKILL.md") {
        return None;
    }
    let slug = name(parts.next()?)?;
    parts.next()?.eq_ignore_ascii_case("skills").then_some(slug)
}

fn origin(path: &str, slug: &str) -> &'static str {
    let path = match path.strip_prefix("file://") {
        Some(uri) => match urlencoding::decode(uri) {
            Ok(decoded) => decoded.replace('\\', "/"),
            Err(_) => return "unknown",
        },
        None => path.replace('\\', "/"),
    };
    let parts: Vec<_> = path.trim_end_matches('/').split('/').collect();
    match parts.as_slice() {
        [.., ".orca", "bots", bot, "skills", skill] if !bot.is_empty() && *skill == slug => {
            "native"
        }
        [.., ".config", "opencode", "skills", skill] if *skill == slug => "global",
        _ => "unknown",
    }
}

fn checked_origin(path: &str, slug: &str) -> Option<&'static str> {
    let decoded = urlencoding::decode(path.strip_prefix("file://").unwrap_or(path)).ok()?;
    let directory = decoded.trim_end_matches(['/', '\\']);
    if directory.rsplit(['/', '\\']).next()? != slug {
        return None;
    }
    Some(origin(path, slug))
}

fn loaded_origin(record: &Record, path: &str) -> Option<&'static str> {
    let source = checked_origin(path, &record.name)?;
    if source == "native" {
        let decoded = urlencoding::decode(path).ok()?;
        if let (Some(launch), Some(loaded)) = (
            super::bot_folder(record.directory.as_deref()),
            super::bot_folder(Some(decoded.as_ref())),
        ) {
            if !launch.eq_ignore_ascii_case(&loaded) {
                return None;
            }
        }
    }
    Some(source)
}

fn markers(record: &mut Record, output: &str) -> Option<()> {
    let decoded = output
        .starts_with('"')
        .then(|| serde_json::from_str::<String>(output).ok())
        .flatten();
    let output = decoded.as_deref().unwrap_or(output);
    // OpenCode puts the base directory in the footer immediately before its
    // file list. Restrict this lookup to the named, closed tool envelope.
    if let Some(header) = output
        .lines()
        .next()
        .filter(|line| line.starts_with("<skill_content "))
    {
        if header != format!("<skill_content name=\"{}\">", record.name) {
            return None;
        }
        let Some(content) = output.trim_end().strip_suffix("</skill_content>") else {
            return Some(());
        };
        let Some((before, files)) = content.rsplit_once("\n<skill_files>") else {
            return Some(());
        };
        if !files.trim_end().ends_with("</skill_files>") {
            return Some(());
        }
        let mut footer = before.trim_end().lines().rev();
        if !footer.next().is_some_and(|line| {
            line.starts_with("Relative paths ")
                && line.ends_with("relative to this base directory.")
        }) {
            return Some(());
        }
        if let Some(path) = footer
            .next()
            .and_then(|line| line.strip_prefix("Base directory for this skill: "))
        {
            record.origin = loaded_origin(record, path)?;
        }
        return Some(());
    }
    let mut in_header = true;
    let last = output.trim_end().lines().next_back();
    for (index, line) in output.lines().enumerate() {
        if matches!(line.trim(), "---" | "</skill_content>") {
            in_header = false;
        }
        if line.len() > 4096 {
            continue;
        }
        if let Some(entry) = line
            .trim()
            .strip_prefix("Native entry: ")
            .filter(|_| in_header && index < 16)
        {
            let mut fields = entry.split_whitespace();
            if let (Some(skill), Some(version)) = (fields.next(), fields.next()) {
                if skill != record.name {
                    return None;
                }
                if version.len() <= 64
                    && version.split('.').count() == 3
                    && version
                        .split('.')
                        .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
                {
                    record.version = Some(version.to_owned());
                }
            }
        }
        if let Some(path) = line
            .trim()
            .strip_prefix("Base directory for this skill: ")
            .filter(|_| (in_header && index < 16) || last == Some(line.trim_end()))
        {
            let source = loaded_origin(record, path)?;
            if source != "unknown" {
                record.origin = source;
                break;
            }
        }
    }
    Some(())
}
