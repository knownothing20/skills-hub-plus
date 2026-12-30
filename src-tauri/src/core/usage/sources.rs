//! Read only the requested ROWID interval. Keep source identifiers and working
//! directories in memory for the caller's attribution and deduplication.
use super::{Record, Source};
use rusqlite::{Connection, Row};

mod command;
#[cfg(test)]
mod tests;

const ORCA: &str = r#"
    SELECT j.session_id, j.payload_json ->> '$.body.callId',
           j.payload_json ->> '$.observedAt', j.payload_json ->> '$.body.input.id',
           j.payload_json ->> '$.body.state',
           CASE WHEN length(CAST(s.record_json AS BLOB)) <= 4194304 AND json_valid(s.record_json)
                THEN s.record_json ->> '$.launchDirectory' END,
           CASE WHEN length(CAST(s.record_json AS BLOB)) <= 4194304 AND json_valid(s.record_json)
                THEN s.record_json ->> '$.provider' END,
           substr(j.payload_json ->> '$.body.output.head', 1, 4096),
           CASE WHEN length(j.output_blob) <= 1048576 THEN j.output_blob END
    FROM journal_items j
    LEFT JOIN agent_session_records s ON s.session_id = j.session_id
    WHERE j.rowid > ?1 AND j.rowid <= ?2 AND j.kind = 'tool-call'
      AND CASE WHEN length(CAST(j.payload_json AS BLOB)) <= 4194304
                    AND json_valid(j.payload_json)
               THEN j.payload_json ->> '$.body.name' = 'skill' END
    ORDER BY j.rowid
"#;

const OPENCODE: &str = r#"
    SELECT p.session_id, p.data ->> '$.callID',
           coalesce(p.data ->> '$.state.time.end', p.data ->> '$.state.time.start',
                    p.time_updated, p.time_created),
           p.data ->> '$.tool', p.data ->> '$.state.status', s.directory,
           p.data ->> '$.state.input.name', p.data ->> '$.state.input.filePath',
           p.data ->> '$.state.metadata.dir'
    FROM part p LEFT JOIN session s ON s.id = p.session_id
    WHERE p.rowid > ?1 AND p.rowid <= ?2
      AND CASE WHEN length(CAST(p.data AS BLOB)) <= 4194304 AND json_valid(p.data)
               THEN p.data ->> '$.type' = 'tool' AND p.data ->> '$.tool' IN ('skill', 'read') END
    ORDER BY p.rowid
"#;

const CODEX: &str = r#"
    SELECT thread_id, item_id, coalesce(completed_at_ms, started_at_ms, created_at_ms),
           item_json ->> '$.command', item_json ->> '$.cwd'
    FROM thread_items
    WHERE rowid > ?1 AND rowid <= ?2 AND item_type = 'commandExecution'
      AND CASE WHEN length(CAST(item_json AS BLOB)) <= 4194304 AND json_valid(item_json)
               THEN item_json ->> '$.status' = 'completed'
                AND item_json ->> '$.exitCode' = 0
                AND length(CAST(item_json ->> '$.command' AS BLOB)) <= 8192
                AND instr(lower(item_json ->> '$.command'), 'skill.md') > 0 END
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
    let mut records = Vec::new();
    while let Some(row) = rows.next()? {
        if let Some(record) = parse(row, source) {
            records.push(record);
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

fn parse(row: &Row<'_>, source: Source) -> Option<Record> {
    let session = text(row, 0)?;
    let call = text(row, 1)?;
    let at = row.get::<_, i64>(2).ok()?;
    if at <= 0 || session.len() > 512 || call.len() > 512 {
        return None;
    }
    let mut record = Record {
        key: format!("{}:{session}{call}", session.len()),
        call: call.to_owned(),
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
    match source {
        Source::Orca => {
            record.name = name(text(row, 3)?)?.to_owned();
            record.kind = outcome(text(row, 4)?)?;
            record.engine = text(row, 6)
                .filter(|provider| matches!(*provider, "opencode2" | "codex" | "opencode"))
                .map(str::to_owned);
            if record.kind == "loaded" {
                if let Some(head) = text(row, 7) {
                    markers(&mut record, head);
                }
                if record.version.is_none() || record.origin == "unknown" {
                    let blob = row.get_ref(8).ok().and_then(|value| value.as_blob().ok());
                    if let Some(output) = blob.and_then(super::decode_blob) {
                        markers(&mut record, &output);
                    }
                }
            }
        }
        Source::OpenCode => match text(row, 3)? {
            "skill" => {
                record.name = name(text(row, 6)?)?.to_owned();
                record.kind = outcome(text(row, 4)?)?;
                if record.kind == "loaded" {
                    if let Some(dir) = text(row, 8) {
                        record.origin = origin(dir, &record.name);
                    }
                }
            }
            "read" if text(row, 4)? == "completed" => {
                record.name = entry_name(text(row, 7)?)?.to_owned();
            }
            _ => return None,
        },
        Source::Codex => {
            record.name = entry_name(command::read_path(text(row, 3)?)?)?.to_owned();
        }
    }
    Some(record)
}

fn outcome(status: &str) -> Option<&'static str> {
    match status {
        "completed" => Some("loaded"),
        "error" | "failed" => Some("failed"),
        _ => None,
    }
}

fn entry_name(path: &str) -> Option<&str> {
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

fn markers(record: &mut Record, output: &str) {
    let decoded = output
        .starts_with('"')
        .then(|| serde_json::from_str::<String>(output).ok())
        .flatten();
    let output = decoded.as_deref().unwrap_or(output);
    let mut in_header = true;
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
                if skill == record.name
                    && version.len() <= 64
                    && version.split('.').count() == 3
                    && version
                        .split('.')
                        .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
                {
                    record.version = Some(version.to_owned());
                }
            }
        }
        if let Some(path) = line.trim().strip_prefix("Base directory for this skill: ") {
            let source = origin(path, &record.name);
            if source != "unknown" {
                record.origin = source;
                break;
            }
        }
    }
}
