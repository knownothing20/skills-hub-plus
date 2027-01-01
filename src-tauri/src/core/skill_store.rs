use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use rusqlite::{params, Connection};
use tauri::Manager;

#[path = "retire_shared.rs"]
mod retire_shared;

const DB_FILE_NAME: &str = "skills_hub.db";
#[allow(dead_code)]
const LEGACY_APP_IDENTIFIERS: &[&str] = &["com.tauri.dev", "com.tauri.dev.skillshub"];

// Schema versioning: bump when making changes and add a migration step.
pub(super) const SCHEMA_VERSION: i32 = 9;

// Minimal schema for MVP: skills, skill_targets, settings, discovered_skills(optional).
const SCHEMA_V1: &str = r#"
CREATE TABLE IF NOT EXISTS skills (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  source_type TEXT NOT NULL,
  source_ref TEXT NULL,
  source_revision TEXT NULL,
  central_path TEXT NOT NULL UNIQUE,
  content_hash TEXT NULL,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  last_sync_at INTEGER NULL,
  last_seen_at INTEGER NOT NULL,
  enabled INTEGER NOT NULL DEFAULT 1,
  status TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS skill_targets (
  id TEXT PRIMARY KEY,
  skill_id TEXT NOT NULL,
  tool TEXT NOT NULL,
  scope TEXT NOT NULL DEFAULT 'global',
  project_path TEXT NULL,
  target_path TEXT NOT NULL,
  mode TEXT NOT NULL,
  status TEXT NOT NULL,
  last_error TEXT NULL,
  synced_at INTEGER NULL,
  instance TEXT NOT NULL DEFAULT '',
  FOREIGN KEY(skill_id) REFERENCES skills(id) ON DELETE CASCADE
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_skill_targets_unique_scope
ON skill_targets(skill_id, tool, scope, COALESCE(project_path, ''), instance);

CREATE TABLE IF NOT EXISTS settings (
  key TEXT PRIMARY KEY,
  value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS discovered_skills (
  id TEXT PRIMARY KEY,
  tool TEXT NOT NULL,
  found_path TEXT NOT NULL,
  name_guess TEXT NULL,
  fingerprint TEXT NULL,
  found_at INTEGER NOT NULL,
  imported_skill_id TEXT NULL,
  FOREIGN KEY(imported_skill_id) REFERENCES skills(id) ON DELETE SET NULL
);

CREATE INDEX IF NOT EXISTS idx_skills_name ON skills(name);
CREATE INDEX IF NOT EXISTS idx_skills_updated_at ON skills(updated_at);

CREATE TABLE IF NOT EXISTS skill_tags (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  name TEXT NOT NULL UNIQUE COLLATE NOCASE,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS skill_baselines (
    skill_id TEXT NOT NULL,
    rel_path TEXT NOT NULL,
    hash TEXT NOT NULL,
    size INTEGER NOT NULL DEFAULT 0,
    UNIQUE(skill_id, rel_path)
);
CREATE INDEX IF NOT EXISTS idx_skill_baselines_skill ON skill_baselines(skill_id);

CREATE TABLE IF NOT EXISTS skill_baseline_history (
    skill_id TEXT NOT NULL,
    fingerprint TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    UNIQUE(skill_id, fingerprint)
);

CREATE TABLE IF NOT EXISTS skill_tag_links (
  skill_id TEXT NOT NULL,
  tag_id INTEGER NOT NULL,
  created_at INTEGER NOT NULL,
  PRIMARY KEY (skill_id, tag_id),
  FOREIGN KEY(skill_id) REFERENCES skills(id) ON DELETE CASCADE,
  FOREIGN KEY(tag_id) REFERENCES skill_tags(id) ON DELETE CASCADE
);
"#;

#[derive(Clone, Debug)]
pub struct SkillStore {
    db_path: PathBuf,
    read_only: bool,
}

#[derive(Clone, Debug)]
pub struct SkillRecord {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub source_type: String,
    pub source_ref: Option<String>,
    pub source_subpath: Option<String>,
    pub source_revision: Option<String>,
    pub central_path: String,
    pub content_hash: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub last_sync_at: Option<i64>,
    pub last_seen_at: i64,
    pub enabled: bool,
    pub status: String,
}

#[derive(Clone, Debug)]
pub struct SkillTargetRecord {
    pub id: String,
    pub skill_id: String,
    pub tool: String,
    pub scope: String,
    pub project_path: Option<String>,
    pub target_path: String,
    pub mode: String,
    pub status: String,
    pub last_error: Option<String>,
    pub synced_at: Option<i64>,
    /// 多实例目录标识（账号 / Profile 名）。空串＝主实例，历史记录全部如此。
    pub instance: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TagRecord {
    pub id: i64,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TagWithCountRecord {
    pub id: i64,
    pub name: String,
    pub skill_count: i64,
    pub updated_at: i64,
}

impl SkillStore {
    pub fn new(db_path: PathBuf) -> Self {
        Self {
            db_path,
            read_only: false,
        }
    }

    /// Preview commands must never create or migrate a database, even on a typo.
    pub fn read_only(db_path: PathBuf) -> Self {
        Self {
            db_path,
            read_only: true,
        }
    }

    #[allow(dead_code)]
    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    pub fn ensure_schema(&self) -> Result<()> {
        self.with_conn(|conn| {
            conn.execute_batch("PRAGMA foreign_keys = ON;")?;

            let user_version: i32 = conn.query_row("PRAGMA user_version;", [], |row| row.get(0))?;
            if user_version == 0 {
                conn.execute_batch(SCHEMA_V1)?;
                // V2: add description column
                conn.execute_batch("ALTER TABLE skills ADD COLUMN description TEXT NULL;")?;
                // V3: add source_subpath column
                conn.execute_batch("ALTER TABLE skills ADD COLUMN source_subpath TEXT NULL;")?;
                migrate_skill_targets_to_v4(conn)?;
                // v4 会重建 skill_targets，把 SCHEMA_V1 里的 instance 列丢掉，
                // 所以新库也要跑一次 v7 把列和索引补回来（带存在性检查）。
                migrate_skill_targets_instance_to_v7(conn)?;
                conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
            } else if user_version < SCHEMA_VERSION {
                // Incremental migrations
                if user_version < 2 {
                    conn.execute_batch("ALTER TABLE skills ADD COLUMN description TEXT NULL;")?;
                }
                if user_version < 3 {
                    conn.execute_batch("ALTER TABLE skills ADD COLUMN source_subpath TEXT NULL;")?;
                }
                if user_version < 4 {
                    migrate_skill_targets_to_v4(conn)?;
                }
                if user_version < 5 {
                    migrate_tags_to_v5(conn)?;
                }
                if user_version < 6 {
                    migrate_skill_enabled_to_v6(conn)?;
                }
                if user_version < 7 {
                    migrate_skill_targets_instance_to_v7(conn)?;
                }
                if user_version < 9 {
                    conn.execute_batch(
                        "CREATE TABLE IF NOT EXISTS skill_baseline_history (
                            skill_id TEXT NOT NULL,
                            fingerprint TEXT NOT NULL,
                            created_at INTEGER NOT NULL,
                            UNIQUE(skill_id, fingerprint)
                        );",
                    )?;
                }
                if user_version < 8 {
                    // v8：对等同步的基线快照（每个技能上次一致时的文件指纹）
                    conn.execute_batch(
                        "CREATE TABLE IF NOT EXISTS skill_baselines (
                            skill_id TEXT NOT NULL,
                            rel_path TEXT NOT NULL,
                            hash TEXT NOT NULL,
                            size INTEGER NOT NULL DEFAULT 0,
                            UNIQUE(skill_id, rel_path)
                        );
                        CREATE INDEX IF NOT EXISTS idx_skill_baselines_skill
                            ON skill_baselines(skill_id);",
                    )?;
                }
                conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
            } else if user_version > SCHEMA_VERSION {
                anyhow::bail!(
                    "database schema version {} is newer than app supports {}",
                    user_version,
                    SCHEMA_VERSION
                );
            }

            Ok(())
        })
    }

    /// 读取一个技能的基线快照：相对路径 -> (hash, size)
    pub fn get_skill_baseline(&self, skill_id: &str) -> Result<Vec<(String, String, i64)>> {
        self.with_conn(|conn| {
            let mut stmt = conn
                .prepare("SELECT rel_path, hash, size FROM skill_baselines WHERE skill_id = ?1")?;
            let rows = stmt.query_map(params![skill_id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            })?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    /// 最近几条基线指纹（新的在前）
    pub fn get_baseline_history(&self, skill_id: &str, limit: usize) -> Result<Vec<String>> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT fingerprint FROM skill_baseline_history WHERE skill_id = ?1 ORDER BY created_at DESC LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![skill_id, limit as i64], |row| {
                row.get::<_, String>(0)
            })?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    /// 每个技能的「内容最后变更时间」——只覆盖有基线历史的部分。
    ///
    /// 为什么不能直接用 `skills.updated_at`：那个字段只在安装、启用/停用、
    /// 设为母版、重建镜像这类**元数据或结构**操作时写入，而真正的内容变更
    /// （用户改技能里的 md、`sync.py pull` 拉下新版本）走的是 `peer_sync`
    /// 的采纳路径——那条路径只写 `skill_baselines` 与 `skill_baseline_history`，
    /// 从来没碰过 `updated_at`。所以拿 `updated_at` 判断「有没有更新过」必然
    /// 漏掉全部真实编辑（2026-11 小红书被误判成「生成」就是这么来的）。
    ///
    /// 这里只返回 `skill_baseline_history` 里有记录的技能；**没有记录的不在这里兜底**，
    /// 因为兜底需要读文件系统（mtime），由调用方结合 `central_path` 处理。
    ///
    /// 返回值 `(latest, edited)`：
    /// - `latest`：最新一条历史的时间。
    /// - `edited`：是否真的被编辑过。历史里只有一条 = 建立基线时落的初次快照，
    ///   不代表内容变更；两条及以上才说明至少发生过一次采纳。
    ///
    /// 注意历史表里混着两套时间单位：早期版本用 `as_secs()` 写入（31 行），
    /// 现在用 `as_millis()`（53 行）。统一按 1e11 为界归一化到毫秒——
    /// 秒级今天是 1.7e9，毫秒级 1.7e12，界线两侧距离足够远，不会误判。
    pub fn get_content_change_map(&self) -> Result<std::collections::HashMap<String, (i64, bool)>> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT h.skill_id,
                        COUNT(*) AS n,
                        MAX(CASE WHEN h.created_at < 100000000000
                                 THEN h.created_at * 1000 ELSE h.created_at END) AS latest
                 FROM skill_baseline_history h
                 GROUP BY h.skill_id",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            })?;
            let mut out = std::collections::HashMap::new();
            for row in rows {
                let (skill_id, count, latest) = row?;
                out.insert(skill_id, (latest, count >= 2));
            }
            Ok(out)
        })
    }

    /// 记一条历史指纹，只保留最近 keep 条
    pub fn push_baseline_history(
        &self,
        skill_id: &str,
        fingerprint: &str,
        keep: usize,
    ) -> Result<()> {
        self.with_conn(|conn| {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            conn.execute(
                "INSERT OR IGNORE INTO skill_baseline_history (skill_id, fingerprint, created_at)
                 VALUES (?1, ?2, ?3)",
                params![skill_id, fingerprint, now],
            )?;
            conn.execute(
                "DELETE FROM skill_baseline_history
                 WHERE skill_id = ?1 AND fingerprint NOT IN (
                     SELECT fingerprint FROM skill_baseline_history
                     WHERE skill_id = ?1 ORDER BY created_at DESC LIMIT ?2
                 )",
                params![skill_id, keep as i64],
            )?;
            Ok(())
        })
    }

    pub(crate) fn sync_progress_key(skill_id: &str) -> String {
        format!("peer_sync_progress_v1:{skill_id}")
    }

    /// 用给定快照整体替换一个技能的基线
    pub fn replace_skill_baseline(
        &self,
        skill_id: &str,
        entries: &[(String, String, i64)],
    ) -> Result<()> {
        self.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            tx.execute("DELETE FROM skill_baselines WHERE skill_id = ?1", params![skill_id])?;
            // A new baseline invalidates all receipts, including after manual adoption.
            tx.execute(
                "DELETE FROM settings WHERE key = ?1",
                params![Self::sync_progress_key(skill_id)],
            )?;
            {
                let mut stmt = tx.prepare(
                    "INSERT INTO skill_baselines (skill_id, rel_path, hash, size) VALUES (?1, ?2, ?3, ?4)",
                )?;
                for (rel, hash, size) in entries {
                    stmt.execute(params![skill_id, rel, hash, size])?;
                }
            }
            tx.commit()?;
            Ok(())
        })
    }

    pub(crate) fn orca_source_hash(&self, skill_id: &str) -> Result<Option<String>> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT hash FROM skill_baselines WHERE skill_id = ?1 AND rel_path = 'SKILL.md'",
            )?;
            let mut rows = stmt.query(params![skill_id])?;
            Ok(rows.next()?.map(|row| row.get(0)).transpose()?)
        })
    }

    pub(crate) fn orca_source_hashes(&self) -> Result<std::collections::BTreeMap<String, String>> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT skill_id, hash FROM skill_baselines WHERE rel_path = 'SKILL.md'",
            )?;
            let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn get_setting(&self, key: &str) -> Result<Option<String>> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare("SELECT value FROM settings WHERE key = ?1")?;
            let mut rows = stmt.query(params![key])?;
            Ok(rows
                .next()?
                .map(|row| row.get::<_, String>(0))
                .transpose()?)
        })
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO settings (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, value],
            )?;
            Ok(())
        })
    }

    /// Avoid losing a simultaneous desktop/CLI edit on the first identity upgrade.
    pub(crate) fn set_setting_if_current(
        &self,
        key: &str,
        prior: Option<&str>,
        value: &str,
    ) -> Result<()> {
        self.with_conn(|conn| {
            let count = if let Some(prior) = prior {
                conn.execute(
                    "UPDATE settings SET value=?1 WHERE key=?2 AND value=?3",
                    params![value, key, prior],
                )?
            } else {
                conn.execute(
                    "INSERT OR IGNORE INTO settings(key,value) VALUES(?1,?2)",
                    params![key, value],
                )?
            };
            anyhow::ensure!(count == 1, "ORCA_STALE");
            Ok(())
        })
    }

    pub fn get_local_now_string(&self) -> Result<String> {
        self.with_conn(|conn| {
            conn.query_row("SELECT datetime('now', 'localtime')", [], |row| row.get(0))
                .map_err(Into::into)
        })
    }

    #[allow(dead_code)]
    pub fn set_onboarding_completed(&self, completed: bool) -> Result<()> {
        self.set_setting(
            "onboarding_completed",
            if completed { "true" } else { "false" },
        )
    }

    pub fn upsert_skill(&self, record: &SkillRecord) -> Result<()> {
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO skills (
          id, name, description, source_type, source_ref, source_subpath, source_revision, central_path, content_hash,
          created_at, updated_at, last_sync_at, last_seen_at, enabled, status
        ) VALUES (
          ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9,
          ?10, ?11, ?12, ?13, ?14, ?15
        )
        ON CONFLICT(id) DO UPDATE SET
          name = excluded.name,
          description = excluded.description,
          source_type = excluded.source_type,
          source_ref = excluded.source_ref,
          source_subpath = excluded.source_subpath,
          source_revision = excluded.source_revision,
          central_path = excluded.central_path,
          content_hash = excluded.content_hash,
          created_at = excluded.created_at,
          updated_at = excluded.updated_at,
          last_sync_at = excluded.last_sync_at,
          last_seen_at = excluded.last_seen_at,
          enabled = excluded.enabled,
          status = excluded.status",
                params![
                    record.id,
                    record.name,
                    record.description,
                    record.source_type,
                    record.source_ref,
                    record.source_subpath,
                    record.source_revision,
                    record.central_path,
                    record.content_hash,
                    record.created_at,
                    record.updated_at,
                    record.last_sync_at,
                    record.last_seen_at,
                    record.enabled as i32,
                    record.status
                ],
            )?;
            Ok(())
        })
    }

    /// The first peer and its baseline become visible together. A concurrent
    /// assignment must never turn this insert into a retarget or a user switch.
    pub(crate) fn add_distribution(
        &self,
        record: &SkillTargetRecord,
        binding: Option<(&str, &str)>,
        content: &std::collections::BTreeMap<String, (String, i64)>,
    ) -> Result<()> {
        self.add_bound_peer(None, record, binding.map(|(k, v)| (k, None, v)), content)
    }

    /// For local adoption the new Skill, first peer, baseline and exact account
    /// or Bot grant must commit together. Never update a pre-existing Skill.
    pub(super) fn add_bound_peer(
        &self,
        new_skill: Option<&SkillRecord>,
        record: &SkillTargetRecord,
        binding: Option<(&str, Option<&str>, &str)>,
        content: &std::collections::BTreeMap<String, (String, i64)>,
    ) -> Result<()> {
        self.with_conn(|conn| {
            let tx = rusqlite::Transaction::new_unchecked(
                conn,
                rusqlite::TransactionBehavior::Immediate,
            )?;
            let id = &record.skill_id;
            if let Some(skill) = new_skill {
                anyhow::ensure!(skill.id == *id, "SKILL_CHANGED");
                let created = tx.execute(
                    "INSERT INTO skills(id,name,description,source_type,source_ref,central_path,
                        content_hash,created_at,updated_at,last_sync_at,last_seen_at,enabled,status)
                     SELECT ?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,1,'ok'
                     WHERE NOT EXISTS(SELECT 1 FROM skills WHERE name=?2 COLLATE NOCASE
                        OR central_path=?6 COLLATE NOCASE OR source_ref=?5 COLLATE NOCASE)",
                    params![
                        id,
                        skill.name,
                        skill.description,
                        skill.source_type,
                        skill.source_ref,
                        skill.central_path,
                        skill.content_hash,
                        skill.created_at,
                        skill.updated_at,
                        skill.last_sync_at,
                        skill.last_seen_at
                    ],
                )?;
                anyhow::ensure!(created == 1, "LOCAL_CONFLICT");
                tx.execute(
                    "INSERT INTO settings(key,value) VALUES(?1,?2)",
                    params![format!("local_adopted:{id}"), record.id],
                )?;
            }
            if new_skill.is_none() && record.tool == super::bot_sync::TOOL {
                // Authorize just this path, including an engine-specific Bot root.
                tx.execute(
                    "INSERT INTO settings(key,value) VALUES(?1,?2)",
                    params![format!("local_linked:{}", record.id), record.target_path],
                )?;
            }
            let free: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM skills WHERE id=?1 AND enabled=1)
                 AND NOT EXISTS(SELECT 1 FROM skill_targets WHERE target_path=?2
                 OR (skill_id=?1 AND tool=?3 AND instance=?4 AND scope='global'))",
                params![id, record.target_path, record.tool, record.instance],
                |r| r.get(0),
            )?;
            anyhow::ensure!(free, "TARGET_CHANGED");
            let seed: bool = tx.query_row(
                "SELECT NOT EXISTS(SELECT 1 FROM skill_targets WHERE skill_id=?1)
                 AND NOT EXISTS(SELECT 1 FROM skill_baselines WHERE skill_id=?1)",
                [id],
                |r| r.get(0),
            )?;
            if seed {
                let mut insert = tx.prepare(
                    "INSERT INTO skill_baselines(skill_id,rel_path,hash,size) VALUES(?1,?2,?3,?4)",
                )?;
                for (rel, (hash, size)) in content {
                    insert.execute(params![id, rel, hash, size])?;
                }
                tx.execute(
                    "INSERT OR IGNORE INTO skill_baseline_history(skill_id,fingerprint,created_at)
                     VALUES (?1,?2,?3)",
                    params![
                        id,
                        super::peer_sync::snapshot_fingerprint(content),
                        record.synced_at
                    ],
                )?;
            } else {
                let mut stmt =
                    tx.prepare("SELECT rel_path,hash,size FROM skill_baselines WHERE skill_id=?1")?;
                let rows = stmt.query_map([id], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))?;
                let current = rows
                    .collect::<rusqlite::Result<std::collections::BTreeMap<String, (String, i64)>>>(
                    )?;
                anyhow::ensure!(current == *content, "BASELINE_CHANGED");
            }
            upsert_skill_target_on_conn(&tx, record)?;
            if let Some((k, prior, v)) = binding {
                if let Some(previous) = prior {
                    let count = tx.execute(
                        "UPDATE settings SET value=?1 WHERE key=?2 AND value=?3",
                        params![v, k, previous],
                    )?;
                    anyhow::ensure!(count == 1, "BINDING_CHANGED");
                } else {
                    tx.execute("INSERT INTO settings(key,value) VALUES(?1,?2)", [k, v])?;
                }
            }
            tx.commit()?;
            Ok(())
        })
    }

    pub fn upsert_skill_target(&self, record: &SkillTargetRecord) -> Result<()> {
        self.with_conn(|conn| {
            upsert_skill_target_on_conn(conn, record)?;
            Ok(())
        })
    }

    /// Commit a tool configuration and every target row derived from it as one
    /// SQLite transaction. Filesystem migration is performed separately with a
    /// rollback journal; this method guarantees the database never exposes a
    /// partially migrated set of targets or a config that disagrees with them.
    pub fn set_setting_and_skill_targets_atomically(
        &self,
        setting_key: &str,
        setting_value: &str,
        targets: &[SkillTargetRecord],
    ) -> Result<()> {
        self.with_conn(|conn| {
            let transaction = conn.unchecked_transaction()?;
            for target in targets {
                upsert_skill_target_on_conn(&transaction, target)?;
            }
            transaction.execute(
                "INSERT INTO settings (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![setting_key, setting_value],
            )?;
            transaction
                .commit()
                .context("commit tool config and migrated targets")
        })
    }

    /// Restore every saved target row and enable its Skill as one SQLite
    /// transaction. A failure in any row or in the final Skill update leaves
    /// all database state exactly as it was before this call.
    pub fn enable_skill_with_targets_atomically(
        &self,
        skill_id: &str,
        targets: &[SkillTargetRecord],
    ) -> Result<()> {
        self.with_conn(|conn| {
            let transaction = conn.unchecked_transaction()?;
            for target in targets {
                if target.skill_id != skill_id {
                    anyhow::bail!("target does not belong to Skill: {}", target.id);
                }
                upsert_skill_target_on_conn(&transaction, target)?;
            }
            let changed = transaction.execute(
                // 切换启用状态不是「内容更新」：这里刻意不碰 updated_at。
                // 卡片上的时间戳用 created_at 是否等于 updated_at 来区分
                // 「生成」与「更新」，一旦开关也写 updated_at，任何被关掉
                // 再打开的技能都会被误标成「更新过」（2026-11 用户反馈）。
                "UPDATE skills SET enabled = 1 WHERE id = ?1",
                params![skill_id],
            )?;
            if changed == 0 {
                anyhow::bail!("skill not found: {}", skill_id);
            }
            transaction
                .commit()
                .context("commit restored targets and enabled Skill")
        })
    }

    /// Paused peers can become eligible without changing a single Skill file.
    pub(crate) fn paused_bot_skills(&self) -> Result<Vec<String>> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT DISTINCT t.skill_id FROM skill_targets t JOIN settings s
                 ON s.key = 'account_paused_v1:' || t.id
                 WHERE t.tool=?1 AND t.status='ok' AND s.value<>''",
            )?;
            let rows = stmt.query_map([super::bot_sync::TOOL], |r| r.get(0))?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
    }

    /// Membership only. Content timestamps must not trigger a fresh audit loop.
    pub(crate) fn membership(&self) -> Result<Vec<(String, String, String)>> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id,central_path,'' FROM skills UNION ALL
                 SELECT id,target_path,status FROM skill_targets ORDER BY 1,2,3",
            )?;
            let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
    }

    pub fn list_skills(&self) -> Result<Vec<SkillRecord>> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
        "SELECT id, name, description, source_type, source_ref, source_subpath, source_revision, central_path, content_hash,
                created_at, updated_at, last_sync_at, last_seen_at, enabled, status
         FROM skills
         ORDER BY updated_at DESC",
      )?;
            let rows = stmt.query_map([], |row| {
                Ok(SkillRecord {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    description: row.get(2)?,
                    source_type: row.get(3)?,
                    source_ref: row.get(4)?,
                    source_subpath: row.get(5)?,
                    source_revision: row.get(6)?,
                    central_path: row.get(7)?,
                    content_hash: row.get(8)?,
                    created_at: row.get(9)?,
                    updated_at: row.get(10)?,
                    last_sync_at: row.get(11)?,
                    last_seen_at: row.get(12)?,
                    enabled: row.get::<_, i32>(13)? != 0,
                    status: row.get(14)?,
                })
            })?;

            let mut items = Vec::new();
            for row in rows {
                items.push(row?);
            }
            Ok(items)
        })
    }

    pub fn get_skill_by_id(&self, skill_id: &str) -> Result<Option<SkillRecord>> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
        "SELECT id, name, description, source_type, source_ref, source_subpath, source_revision, central_path, content_hash,
                created_at, updated_at, last_sync_at, last_seen_at, enabled, status
         FROM skills
         WHERE id = ?1
         LIMIT 1",
      )?;
            let mut rows = stmt.query(params![skill_id])?;
            if let Some(row) = rows.next()? {
                Ok(Some(SkillRecord {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    description: row.get(2)?,
                    source_type: row.get(3)?,
                    source_ref: row.get(4)?,
                    source_subpath: row.get(5)?,
                    source_revision: row.get(6)?,
                    central_path: row.get(7)?,
                    content_hash: row.get(8)?,
                    created_at: row.get(9)?,
                    updated_at: row.get(10)?,
                    last_sync_at: row.get(11)?,
                    last_seen_at: row.get(12)?,
                    enabled: row.get::<_, i32>(13)? != 0,
                    status: row.get(14)?,
                }))
            } else {
                Ok(None)
            }
        })
    }

    pub fn update_skill_description(
        &self,
        skill_id: &str,
        description: Option<&str>,
    ) -> Result<()> {
        self.with_conn(|conn| {
            conn.execute(
                "UPDATE skills SET description = ?1 WHERE id = ?2",
                params![description, skill_id],
            )?;
            Ok(())
        })
    }

    pub fn set_skill_enabled(&self, skill_id: &str, enabled: bool) -> Result<()> {
        self.with_conn(|conn| {
            let changed = conn.execute(
                // 同上：开关状态变化不改变内容，不该污染 updated_at。
                "UPDATE skills SET enabled = ?1 WHERE id = ?2",
                params![enabled as i32, skill_id],
            )?;
            if changed == 0 {
                anyhow::bail!("skill not found: {}", skill_id);
            }
            Ok(())
        })
    }

    pub(crate) fn locally_adopted_ids(&self) -> Result<std::collections::HashSet<String>> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT s.id FROM skills s JOIN settings t ON t.key='local_adopted:' || s.id",
            )?;
            let rows = stmt.query_map([], |row| row.get(0))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn delete_skill(&self, skill_id: &str) -> Result<()> {
        self.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            tx.execute("DELETE FROM skills WHERE id = ?1", params![skill_id])?;
            tx.execute(
                "DELETE FROM settings WHERE key = ?1",
                params![format!("local_adopted:{skill_id}")],
            )?;
            // 基线表没有外键，跟着一起清掉
            let _ = tx.execute(
                "DELETE FROM skill_baselines WHERE skill_id = ?1",
                params![skill_id],
            );
            tx.commit()?;
            Ok(())
        })
    }

    pub fn create_tag(&self, name: &str) -> Result<TagRecord> {
        let normalized = normalize_tag_name(name)?;
        self.with_conn(|conn| {
            let now = now_ms();
            conn.execute(
                "INSERT INTO skill_tags (name, created_at, updated_at) VALUES (?1, ?2, ?2)",
                params![normalized, now],
            )
            .with_context(|| format!("tag already exists: {}", normalized))?;
            let id = conn.last_insert_rowid();
            Ok(TagRecord {
                id,
                name: normalized,
            })
        })
    }

    pub fn rename_tag(&self, tag_id: i64, name: &str) -> Result<TagRecord> {
        let normalized = normalize_tag_name(name)?;
        self.with_conn(|conn| {
            let changed = conn
                .execute(
                    "UPDATE skill_tags SET name = ?1, updated_at = ?2 WHERE id = ?3",
                    params![normalized, now_ms(), tag_id],
                )
                .with_context(|| format!("tag already exists: {}", normalized))?;
            if changed == 0 {
                anyhow::bail!("tag not found: {}", tag_id);
            }
            Ok(TagRecord {
                id: tag_id,
                name: normalized,
            })
        })
    }

    pub fn delete_tag(&self, tag_id: i64) -> Result<()> {
        self.with_conn(|conn| {
            conn.execute("DELETE FROM skill_tags WHERE id = ?1", params![tag_id])?;
            Ok(())
        })
    }

    pub fn list_tags_with_counts(&self) -> Result<Vec<TagWithCountRecord>> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT t.id, t.name, COUNT(l.skill_id) AS skill_count,
                        COALESCE(MAX(l.created_at), t.updated_at) AS last_used_at
                 FROM skill_tags t
                 LEFT JOIN skill_tag_links l ON l.tag_id = t.id
                 GROUP BY t.id, t.name, t.updated_at
                 ORDER BY LOWER(t.name) ASC",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok(TagWithCountRecord {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    skill_count: row.get(2)?,
                    updated_at: row.get(3)?,
                })
            })?;

            let mut items = Vec::new();
            for row in rows {
                items.push(row?);
            }
            Ok(items)
        })
    }

    pub fn get_skill_tags(&self, skill_id: &str) -> Result<Vec<TagRecord>> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT t.id, t.name
                 FROM skill_tags t
                 INNER JOIN skill_tag_links l ON l.tag_id = t.id
                 WHERE l.skill_id = ?1
                 ORDER BY LOWER(t.name) ASC",
            )?;
            let rows = stmt.query_map(params![skill_id], |row| {
                Ok(TagRecord {
                    id: row.get(0)?,
                    name: row.get(1)?,
                })
            })?;

            let mut items = Vec::new();
            for row in rows {
                items.push(row?);
            }
            Ok(items)
        })
    }

    pub fn set_skill_tags(&self, skill_id: &str, tag_ids: &[i64]) -> Result<()> {
        self.with_conn(|conn| {
            let now = now_ms();
            conn.execute_batch("BEGIN;")?;
            let result = (|| -> Result<()> {
                conn.execute(
                    "DELETE FROM skill_tag_links WHERE skill_id = ?1",
                    params![skill_id],
                )?;
                for tag_id in tag_ids {
                    conn.execute(
                        "INSERT OR IGNORE INTO skill_tag_links (skill_id, tag_id, created_at)
                         VALUES (?1, ?2, ?3)",
                        params![skill_id, tag_id, now],
                    )?;
                }
                Ok(())
            })();

            match result {
                Ok(()) => {
                    conn.execute_batch("COMMIT;")?;
                    Ok(())
                }
                Err(err) => {
                    let _ = conn.execute_batch("ROLLBACK;");
                    Err(err)
                }
            }
        })
    }

    pub fn list_untagged_skill_ids(&self) -> Result<Vec<String>> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT s.id
                 FROM skills s
                 WHERE NOT EXISTS (
                   SELECT 1 FROM skill_tag_links l WHERE l.skill_id = s.id
                 )
                 ORDER BY s.updated_at DESC",
            )?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
            let mut items = Vec::new();
            for row in rows {
                items.push(row?);
            }
            Ok(items)
        })
    }

    pub fn list_skill_targets(&self, skill_id: &str) -> Result<Vec<SkillTargetRecord>> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, skill_id, tool, scope, project_path, target_path, mode, status, last_error, synced_at, instance
         FROM skill_targets
         WHERE skill_id = ?1
         ORDER BY tool ASC, scope ASC, project_path ASC, instance ASC",
            )?;
            let rows = stmt.query_map(params![skill_id], read_skill_target)?;

            let mut items = Vec::new();
            for row in rows {
                items.push(row?);
            }
            Ok(items)
        })
    }

    pub(crate) fn overview_targets(&self) -> Result<Vec<SkillTargetRecord>> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, skill_id, tool, scope, project_path, target_path, mode, status, last_error, synced_at, instance
         FROM skill_targets
         ORDER BY skill_id, tool ASC, scope ASC, project_path ASC, instance ASC",
            )?;
            let rows = stmt.query_map([], read_skill_target)?;

            let mut items = Vec::new();
            for row in rows {
                items.push(row?);
            }
            Ok(items)
        })
    }

    pub fn list_skill_targets_by_tool(&self, tool: &str) -> Result<Vec<SkillTargetRecord>> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, skill_id, tool, scope, project_path, target_path, mode, status, last_error, synced_at, instance
         FROM skill_targets
         WHERE tool = ?1
         ORDER BY skill_id ASC, scope ASC, project_path ASC, instance ASC",
            )?;
            let rows = stmt.query_map(params![tool], |row| {
                Ok(SkillTargetRecord {
                    id: row.get(0)?,
                    skill_id: row.get(1)?,
                    tool: row.get(2)?,
                    scope: row.get(3)?,
                    project_path: row.get(4)?,
                    target_path: row.get(5)?,
                    mode: row.get(6)?,
                    status: row.get(7)?,
                    last_error: row.get(8)?,
                    synced_at: row.get(9)?,
                    instance: row.get(10)?,
                })
            })?;

            let mut items = Vec::new();
            for row in rows {
                items.push(row?);
            }
            Ok(items)
        })
    }

    pub fn is_skill_target_path_used_by_another_record(
        &self,
        target_path: &str,
        record_id: &str,
    ) -> Result<bool> {
        self.with_conn(|conn| {
            let count: i64 = conn.query_row(
                "SELECT COUNT(*)
                 FROM skill_targets
                 WHERE target_path = ?1
                   AND id != ?2
                   AND status != 'disabled'",
                params![target_path, record_id],
                |row| row.get(0),
            )?;
            Ok(count > 0)
        })
    }

    /// Return the paths of every other active target row. Callers that mutate
    /// filesystem entries use this broader set to compare physical parent
    /// identity instead of trusting path strings, which may name the same
    /// target through a symlinked or otherwise aliased tool root.
    pub fn list_active_skill_target_paths_except(&self, record_id: &str) -> Result<Vec<String>> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT target_path
                 FROM skill_targets
                 WHERE id != ?1
                   AND status != 'disabled'",
            )?;
            let rows = stmt.query_map(params![record_id], |row| row.get(0))?;

            let mut paths = Vec::new();
            for row in rows {
                paths.push(row?);
            }
            Ok(paths)
        })
    }

    pub fn list_all_skill_target_paths(&self) -> Result<Vec<(String, String)>> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT tool, target_path
         FROM skill_targets",
            )?;
            let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;

            let mut items = Vec::new();
            for row in rows {
                items.push(row?);
            }
            Ok(items)
        })
    }

    /// 取主实例的目标记录（历史行为，`instance = ''`）。
    pub fn get_skill_target(
        &self,
        skill_id: &str,
        tool: &str,
        scope: &str,
        project_path: Option<&str>,
    ) -> Result<Option<SkillTargetRecord>> {
        self.get_skill_target_instance(skill_id, tool, scope, project_path, "")
    }

    /// 取指定实例（账号 / Profile）下的目标记录。
    pub fn get_skill_target_instance(
        &self,
        skill_id: &str,
        tool: &str,
        scope: &str,
        project_path: Option<&str>,
        instance: &str,
    ) -> Result<Option<SkillTargetRecord>> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, skill_id, tool, scope, project_path, target_path, mode, status, last_error, synced_at, instance
         FROM skill_targets
         WHERE skill_id = ?1
           AND tool = ?2
           AND scope = ?3
           AND ((?4 IS NULL AND project_path IS NULL) OR project_path = ?4)
           AND instance = ?5",
            )?;
            let mut rows = stmt.query(params![skill_id, tool, scope, project_path, instance])?;
            if let Some(row) = rows.next()? {
                Ok(Some(SkillTargetRecord {
                    id: row.get(0)?,
                    skill_id: row.get(1)?,
                    tool: row.get(2)?,
                    scope: row.get(3)?,
                    project_path: row.get(4)?,
                    target_path: row.get(5)?,
                    mode: row.get(6)?,
                    status: row.get(7)?,
                    last_error: row.get(8)?,
                    synced_at: row.get(9)?,
                    instance: row.get(10)?,
                }))
            } else {
                Ok(None)
            }
        })
    }

    /// 删除指定实例的目标记录。
    pub fn delete_skill_target_instance(
        &self,
        skill_id: &str,
        tool: &str,
        scope: &str,
        project_path: Option<&str>,
        instance: &str,
    ) -> Result<()> {
        self.with_conn(|conn| {
            let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
            if scope == "global" && project_path.is_none() {
                tx.execute(
                    "DELETE FROM settings WHERE key IN (SELECT 'local_linked:' || id FROM skill_targets
                     WHERE skill_id=?1 AND tool=?2 AND scope='global' AND instance=?3)",
                    params![skill_id, tool, instance],
                )?;
            }
            let removed = tx.execute(
                "DELETE FROM skill_targets
                 WHERE skill_id = ?1
                   AND tool = ?2
                   AND scope = ?3
                   AND ((?4 IS NULL AND project_path IS NULL) OR project_path = ?4)
                   AND instance = ?5",
                params![skill_id, tool, scope, project_path, instance],
            )?;
            // A later rescan must not undo an explicit withdrawal.
            if removed > 0 && scope == "global" && project_path.is_none() {
                tx.execute("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,'1')",
                    [Self::detached_key(skill_id, tool, instance)])?;
            }
            tx.commit()?;
            Ok(())
        })
    }

    pub(super) fn detached_key(id: &str, tool: &str, instance: &str) -> String {
        format!("local_detached:{id}:{}:{tool}:{instance}", tool.len())
    }

    pub fn update_skill_target_status(
        &self,
        skill_id: &str,
        tool: &str,
        scope: &str,
        project_path: Option<&str>,
        status: &str,
    ) -> Result<()> {
        self.update_skill_target_status_instance(skill_id, tool, scope, project_path, "", status)
    }

    /// 更新指定实例的目标状态。
    pub fn update_skill_target_status_instance(
        &self,
        skill_id: &str,
        tool: &str,
        scope: &str,
        project_path: Option<&str>,
        instance: &str,
        status: &str,
    ) -> Result<()> {
        self.with_conn(|conn| {
            conn.execute(
                "UPDATE skill_targets
                 SET status = ?6
                 WHERE skill_id = ?1
                   AND tool = ?2
                   AND scope = ?3
                   AND ((?4 IS NULL AND project_path IS NULL) OR project_path = ?4)
                   AND instance = ?5",
                params![skill_id, tool, scope, project_path, instance, status],
            )?;
            Ok(())
        })
    }

    fn with_conn<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let conn = if self.read_only {
            Connection::open_with_flags(&self.db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        } else {
            Connection::open(&self.db_path)
        }
        .with_context(|| format!("failed to open db at {:?}", self.db_path))?;
        // Enforce foreign key constraints on every connection (rusqlite PRAGMA is per-connection).
        conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        f(&conn)
    }
}

fn read_skill_target(row: &rusqlite::Row<'_>) -> rusqlite::Result<SkillTargetRecord> {
    Ok(SkillTargetRecord {
        id: row.get(0)?,
        skill_id: row.get(1)?,
        tool: row.get(2)?,
        scope: row.get(3)?,
        project_path: row.get(4)?,
        target_path: row.get(5)?,
        mode: row.get(6)?,
        status: row.get(7)?,
        last_error: row.get(8)?,
        synced_at: row.get(9)?,
        instance: row.get(10)?,
    })
}

fn upsert_skill_target_on_conn(conn: &Connection, record: &SkillTargetRecord) -> Result<()> {
    conn.execute(
        "INSERT INTO skill_targets (
          id, skill_id, tool, scope, project_path, target_path, mode, status, last_error, synced_at, instance
        ) VALUES (
          ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11
        )
        ON CONFLICT DO UPDATE SET
          target_path = excluded.target_path,
          mode = excluded.mode,
          status = excluded.status,
          last_error = excluded.last_error,
          synced_at = excluded.synced_at",
        params![
            record.id,
            record.skill_id,
            record.tool,
            record.scope,
            record.project_path,
            record.target_path,
            record.mode,
            record.status,
            record.last_error,
            record.synced_at,
            record.instance
        ],
    )?;
    Ok(())
}

fn migrate_skill_targets_to_v4(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "BEGIN;
         DROP INDEX IF EXISTS idx_skill_targets_unique_scope;
         CREATE TABLE skill_targets_new (
           id TEXT PRIMARY KEY,
           skill_id TEXT NOT NULL,
           tool TEXT NOT NULL,
           scope TEXT NOT NULL DEFAULT 'global',
           project_path TEXT NULL,
           target_path TEXT NOT NULL,
           mode TEXT NOT NULL,
           status TEXT NOT NULL,
           last_error TEXT NULL,
           synced_at INTEGER NULL,
           FOREIGN KEY(skill_id) REFERENCES skills(id) ON DELETE CASCADE
         );
         INSERT INTO skill_targets_new (
           id, skill_id, tool, scope, project_path, target_path, mode, status, last_error, synced_at
         )
         SELECT id, skill_id, tool, 'global', NULL, target_path, mode, status, last_error, synced_at
         FROM skill_targets;
         DROP TABLE skill_targets;
         ALTER TABLE skill_targets_new RENAME TO skill_targets;
         CREATE UNIQUE INDEX idx_skill_targets_unique_scope
         ON skill_targets(skill_id, tool, scope, COALESCE(project_path, ''));
         COMMIT;",
    )?;
    Ok(())
}

fn migrate_tags_to_v5(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS skill_tags (
           id INTEGER PRIMARY KEY AUTOINCREMENT,
           name TEXT NOT NULL UNIQUE COLLATE NOCASE,
           created_at INTEGER NOT NULL,
           updated_at INTEGER NOT NULL
         );

         CREATE TABLE IF NOT EXISTS skill_tag_links (
           skill_id TEXT NOT NULL,
           tag_id INTEGER NOT NULL,
           created_at INTEGER NOT NULL,
           PRIMARY KEY (skill_id, tag_id),
           FOREIGN KEY(skill_id) REFERENCES skills(id) ON DELETE CASCADE,
           FOREIGN KEY(tag_id) REFERENCES skill_tags(id) ON DELETE CASCADE
         );",
    )?;
    Ok(())
}

fn migrate_skill_enabled_to_v6(conn: &Connection) -> Result<()> {
    conn.execute_batch("ALTER TABLE skills ADD COLUMN enabled INTEGER NOT NULL DEFAULT 1;")?;
    Ok(())
}

/// V7：一个工具可以有多个实例目录（多账号 / 多 Profile）。
///
/// 空串代表「主实例」——历史上每个工具只有一条记录，迁移后它们全部落成
/// 主实例，行为不变。唯一索引必须带上 instance，否则同一技能在同一工具的
/// 第二个账号目录会被约束挡掉。
fn migrate_skill_targets_instance_to_v7(conn: &Connection) -> Result<()> {
    conn.execute_batch("BEGIN;")?;
    // 全新安装时 SCHEMA_V1 已经带 instance，重复 ADD COLUMN 会报错；
    // 老库则是从 v4 的表结构升上来，需要补列。
    if !has_column(conn, "skill_targets", "instance")? {
        conn.execute_batch(
            "ALTER TABLE skill_targets ADD COLUMN instance TEXT NOT NULL DEFAULT '';",
        )?;
    }
    conn.execute_batch(
        "DROP INDEX IF EXISTS idx_skill_targets_unique_scope;
         CREATE UNIQUE INDEX idx_skill_targets_unique_scope
         ON skill_targets(skill_id, tool, scope, COALESCE(project_path, ''), instance);
         COMMIT;",
    )?;
    Ok(())
}

fn has_column(conn: &Connection, table: &str, column: &str) -> Result<bool> {
    let sql = match table {
        "skill_targets" => "PRAGMA table_info(skill_targets)",
        "skills" => "PRAGMA table_info(skills)",
        _ => return Ok(false),
    };
    let mut stmt = conn.prepare(sql)?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let name: String = row.get(1)?;
        if name.eq_ignore_ascii_case(column) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn normalize_tag_name(name: &str) -> Result<String> {
    let normalized = name.trim().to_string();
    if normalized.is_empty() {
        anyhow::bail!("tag name cannot be empty");
    }
    Ok(normalized)
}

fn now_ms() -> i64 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::SystemTime::UNIX_EPOCH)
        .unwrap_or_default();
    now.as_millis() as i64
}

pub fn default_db_path<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> Result<PathBuf> {
    let app_dir = app
        .path()
        .app_data_dir()
        .context("failed to resolve app data dir")?;
    std::fs::create_dir_all(&app_dir)
        .with_context(|| format!("failed to create app data dir {:?}", app_dir))?;
    Ok(app_dir.join(DB_FILE_NAME))
}

#[allow(dead_code)]
pub fn migrate_legacy_db_if_needed(target_db_path: &Path) -> Result<()> {
    let Some(data_dir) = dirs::data_dir() else {
        return Ok(());
    };

    if let Ok(true) = db_has_any_skills(target_db_path) {
        return Ok(());
    }

    let legacy_db_path = LEGACY_APP_IDENTIFIERS
        .iter()
        .map(|id| data_dir.join(id).join(DB_FILE_NAME))
        .find(|path| path.exists());

    let Some(legacy_db_path) = legacy_db_path else {
        return Ok(());
    };

    if legacy_db_path == target_db_path {
        return Ok(());
    }

    if let Some(parent) = target_db_path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("failed to create app data dir {:?}", parent))?;
    }

    if target_db_path.exists() {
        let backup = target_db_path.with_extension(format!(
            "bak-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs()
        ));
        std::fs::rename(target_db_path, &backup).with_context(|| {
            format!(
                "failed to backup existing db {:?} -> {:?}",
                target_db_path, backup
            )
        })?;
    }

    std::fs::copy(&legacy_db_path, target_db_path).with_context(|| {
        format!(
            "failed to migrate legacy db {:?} -> {:?}",
            legacy_db_path, target_db_path
        )
    })?;

    Ok(())
}

#[allow(dead_code)]
fn db_has_any_skills(db_path: &Path) -> Result<bool> {
    if !db_path.exists() {
        return Ok(false);
    }

    let conn =
        Connection::open(db_path).with_context(|| format!("failed to open db at {:?}", db_path))?;
    let has_table: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='skills';",
        [],
        |row| row.get(0),
    )?;
    if has_table == 0 {
        return Ok(false);
    }

    let count: i64 = conn.query_row("SELECT COUNT(*) FROM skills;", [], |row| row.get(0))?;
    Ok(count > 0)
}

#[cfg(test)]
#[path = "tests/skill_store.rs"]
mod tests;

#[cfg(test)]
mod preview_tests {
    use super::*;

    #[test]
    fn read_only_store_neither_creates_nor_writes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preview.db");
        let preview = SkillStore::read_only(path.clone());
        assert!(preview.list_skills().is_err());
        assert!(!path.exists());
        let store = SkillStore::new(path);
        store.ensure_schema().unwrap();
        store.set_setting("preview", "original").unwrap();
        assert!(preview.set_setting("preview", "modified").is_err());
        assert_eq!(
            preview.get_setting("preview").unwrap().as_deref(),
            Some("original")
        );
    }
}
