//! Local-only persistence (§10). Single SQLite file at a standard app-data
//! location; no network, no telemetry. Written on every transition (timer
//! snapshot) and on every session completion.

use std::path::Path;

use hourglass_core::stats::SessionRecord;
use hourglass_core::tags::Tag;
use hourglass_core::{Settings, TimerSnapshot};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("database: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("serialization: {0}")]
    Serde(#[from] serde_json::Error),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T, E = StoreError> = std::result::Result<T, E>;

/// Full local-data export (§10): settings + tags + sessions.
#[derive(Debug, Serialize, Deserialize)]
pub struct Export {
    pub settings: Settings,
    pub tags: Vec<Tag>,
    pub sessions: Vec<SessionRecord>,
}

pub struct Store {
    conn: Connection,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        Self::migrate(&conn)?;
        let store = Self { conn };
        store.ensure_default_tags()?;
        Ok(store)
    }

    fn migrate(conn: &Connection) -> Result<()> {
        conn.execute_batch(
            "BEGIN;
             CREATE TABLE IF NOT EXISTS settings (
                 key   TEXT PRIMARY KEY,
                 value TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS tags (
                 id         TEXT PRIMARY KEY,
                 title      TEXT NOT NULL UNIQUE,
                 color      TEXT NOT NULL,
                 sort_order INTEGER NOT NULL,
                 preset     TEXT
             );
             CREATE TABLE IF NOT EXISTS sessions (
                 id               TEXT PRIMARY KEY,
                 phase            TEXT NOT NULL,
                 title            TEXT NOT NULL,
                 tag              TEXT NOT NULL,
                 started_at       INTEGER NOT NULL,
                 ended_at         INTEGER NOT NULL,
                 duration_seconds INTEGER NOT NULL,
                 completed        INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_sessions_started ON sessions(started_at);
             CREATE TABLE IF NOT EXISTS timer_state (
                 id       INTEGER PRIMARY KEY CHECK (id = 0),
                 snapshot TEXT NOT NULL
             );
             COMMIT;",
        )?;
        Ok(())
    }

    fn ensure_default_tags(&self) -> Result<()> {
        let n: i64 = self.conn.query_row("SELECT count(*) FROM tags", [], |r| r.get(0))?;
        if n == 0 {
            for tag in hourglass_core::tags::defaults() {
                self.insert_tag(&tag)?;
            }
        }
        Ok(())
    }

    // ---- Settings (§5) --------------------------------------------------

    pub fn load_settings(&self) -> Result<Settings> {
        let value: Option<String> = self
            .conn
            .query_row("SELECT value FROM settings WHERE key = 'settings'", [], |r| r.get(0))
            .optional()?;
        match value {
            Some(json) => Ok(serde_json::from_str(&json)?),
            None => Ok(Settings::default()),
        }
    }

    pub fn save_settings(&self, settings: &Settings) -> Result<()> {
        let json = serde_json::to_string(settings)?;
        self.conn.execute(
            "INSERT INTO settings (key, value) VALUES ('settings', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![json],
        )?;
        Ok(())
    }

    // ---- Tags (§13.1) ---------------------------------------------------

    pub fn tags(&self) -> Result<Vec<Tag>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, title, color, sort_order, preset FROM tags ORDER BY sort_order, title",
        )?;
        let rows = stmt.query_map([], |r| {
            let id: String = r.get(0)?;
            let preset: Option<String> = r.get(4)?;
            Ok(Tag {
                id: Uuid::parse_str(&id).map_err(|e| rusqlite::Error::ToSqlConversionFailure(e.into()))?,
                title: r.get(1)?,
                color: r.get(2)?,
                order: r.get(3)?,
                preset: preset.map(|p| serde_json::from_str(&p)).transpose().map_err(|e| {
                    rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, e.into())
                })?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn insert_tag(&self, tag: &Tag) -> Result<()> {
        self.conn.execute(
            "INSERT INTO tags (id, title, color, sort_order, preset)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(id) DO UPDATE SET
               title = excluded.title, color = excluded.color,
               sort_order = excluded.sort_order, preset = excluded.preset",
            params![
                tag.id.to_string(),
                tag.title,
                tag.color,
                tag.order,
                tag.preset.as_ref().map(|p| serde_json::to_string(p)).transpose()?,
            ],
        )?;
        Ok(())
    }

    /// Deleting a tag is irreversible; its sessions become untagged (§13.1).
    pub fn delete_tag(&self, id: &str) -> Result<()> {
        let title: Option<String> = self
            .conn
            .query_row("SELECT title FROM tags WHERE id = ?1", params![id], |r| r.get(0))
            .optional()?;
        let Some(title) = title else { return Ok(()) };
        self.conn.execute("UPDATE sessions SET tag = '' WHERE tag = ?1", params![title])?;
        self.conn.execute("DELETE FROM tags WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// Drag-to-reorder (§13.1): `ids` is the full display order.
    pub fn reorder_tags(&self, ids: &[Uuid]) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        for (i, id) in ids.iter().enumerate() {
            tx.execute("UPDATE tags SET sort_order = ?1 WHERE id = ?2", params![i as i64, id.to_string()])?;
        }
        tx.commit()?;
        Ok(())
    }

    // ---- Sessions (§8.1) -------------------------------------------------

    pub fn insert_session(&self, r: &SessionRecord) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO sessions
             (id, phase, title, tag, started_at, ended_at, duration_seconds, completed)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                r.id.to_string(),
                r.phase.id(),
                r.title,
                r.tag,
                r.started_at,
                r.ended_at,
                r.duration_seconds,
                r.completed as i64,
            ],
        )?;
        Ok(())
    }

    /// All sessions, oldest first (§8.3). `include_incomplete` toggles §8.3's
    /// "Show incomplete sessions".
    pub fn sessions(&self, include_incomplete: bool) -> Result<Vec<SessionRecord>> {
        let sql = if include_incomplete {
            "SELECT id, phase, title, tag, started_at, ended_at, duration_seconds, completed
             FROM sessions ORDER BY started_at"
        } else {
            "SELECT id, phase, title, tag, started_at, ended_at, duration_seconds, completed
             FROM sessions WHERE completed = 1 ORDER BY started_at"
        };
        let mut stmt = self.conn.prepare(sql)?;
        let rows = stmt.query_map([], |r| {
            let id: String = r.get(0)?;
            let phase: String = r.get(1)?;
            let completed: i64 = r.get(7)?;
            Ok(SessionRecord {
                id: Uuid::parse_str(&id)
                    .map_err(|e| rusqlite::Error::ToSqlConversionFailure(e.into()))?,
                phase: hourglass_core::Phase::parse(&phase)
                    .ok_or_else(|| rusqlite::Error::InvalidQuery)?,
                title: r.get(2)?,
                tag: r.get(3)?,
                started_at: r.get(4)?,
                ended_at: r.get(5)?,
                duration_seconds: r.get::<_, i64>(6)? as u32,
                completed: completed != 0,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn delete_session(&self, id: &str) -> Result<()> {
        self.conn.execute("DELETE FROM sessions WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// §8.6 Reset Statistics: wipes all session history. Irreversible.
    pub fn delete_all_sessions(&self) -> Result<usize> {
        let n = self.conn.execute("DELETE FROM sessions", [])?;
        Ok(n)
    }

    // ---- Timer snapshot (§10) ---------------------------------------------

    pub fn save_snapshot(&self, snap: &TimerSnapshot) -> Result<()> {
        let json = serde_json::to_string(snap)?;
        self.conn.execute(
            "INSERT INTO timer_state (id, snapshot) VALUES (0, ?1)
             ON CONFLICT(id) DO UPDATE SET snapshot = excluded.snapshot",
            params![json],
        )?;
        Ok(())
    }

    pub fn load_snapshot(&self) -> Result<Option<TimerSnapshot>> {
        let json: Option<String> = self
            .conn
            .query_row("SELECT snapshot FROM timer_state WHERE id = 0", [], |r| r.get(0))
            .optional()?;
        match json {
            Some(s) => Ok(Some(serde_json::from_str(&s)?)),
            None => Ok(None),
        }
    }

    pub fn clear_snapshot(&self) -> Result<()> {
        self.conn.execute("DELETE FROM timer_state WHERE id = 0", [])?;
        Ok(())
    }

    // ---- Export (§10) ------------------------------------------------------

    pub fn export_all(&self) -> Result<String> {
        let export = Export {
            settings: self.load_settings()?,
            tags: self.tags()?,
            sessions: self.sessions(true)?,
        };
        Ok(serde_json::to_string_pretty(&export)?)
    }
}
