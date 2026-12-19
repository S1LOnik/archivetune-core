// ArchiveTune (2026)
// © Rukamori — github.com/rukamori
// GPL-3.0 License | Contributors: see git history

#![forbid(unsafe_code)]

//! Unified SQLite store (`rusqlite`, bundled) for play history & stats CRDT/merge
//! and LAN cache index metadata.

use at_proto::{ConnectStatsEvent, ConnectStatsSongMeta, TrackSource};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, thiserror::Error)]
pub enum CacheError {
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MergeReport {
    pub accepted_count: u32,
    pub updated_count: u32,
    pub skipped_count: u32,
    pub total_unified_events: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheObjectRecord {
    pub atid: String,
    pub track_id: String,
    pub source: TrackSource,
    pub mime_type: String,
    pub size_bytes: u64,
    pub sha256: String,
    pub local_path: String,
    pub created_at_ms: u64,
    pub last_accessed_at_ms: u64,
    pub pinned: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatsSummaryTotals {
    pub total_play_time_ms: u64,
    pub total_events: u32,
}

pub struct CacheStore {
    conn: Connection,
}

impl CacheStore {
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self, CacheError> {
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        let store = Self { conn };
        store.init_schema()?;
        Ok(store)
    }

    pub fn open_in_memory() -> Result<Self, CacheError> {
        let conn = Connection::open_in_memory()?;
        let store = Self { conn };
        store.init_schema()?;
        Ok(store)
    }

    fn init_schema(&self) -> Result<(), CacheError> {
        self.conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS stats_events (
                event_uuid TEXT PRIMARY KEY,
                source_device_id TEXT NOT NULL,
                song_id TEXT NOT NULL,
                timestamp_ms INTEGER NOT NULL,
                play_time_ms INTEGER NOT NULL,
                updated_at_ms INTEGER NOT NULL,
                title TEXT NOT NULL,
                artist TEXT NOT NULL,
                album TEXT,
                thumbnail_url TEXT,
                duration_ms INTEGER NOT NULL,
                source TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_stats_events_updated
                ON stats_events(updated_at_ms, event_uuid);

            CREATE TABLE IF NOT EXISTS peer_cursors (
                peer_device_id TEXT PRIMARY KEY,
                cursor_ms INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS cache_objects (
                atid TEXT PRIMARY KEY,
                track_id TEXT NOT NULL,
                source TEXT NOT NULL,
                mime_type TEXT NOT NULL,
                size_bytes INTEGER NOT NULL,
                sha256 TEXT NOT NULL,
                local_path TEXT NOT NULL,
                created_at_ms INTEGER NOT NULL,
                last_accessed_at_ms INTEGER NOT NULL,
                pinned INTEGER NOT NULL DEFAULT 0
            );

            CREATE INDEX IF NOT EXISTS idx_cache_objects_lru
                ON cache_objects(pinned, last_accessed_at_ms);
            "#,
        )?;
        Ok(())
    }

    /// Idempotent LWW CRDT merge of `ConnectStatsEvent`s.
    pub fn merge_stats_events(
        &mut self,
        events: &[ConnectStatsEvent],
    ) -> Result<MergeReport, CacheError> {
        let tx = self.conn.transaction()?;
        let mut report = MergeReport::default();

        for ev in events {
            let existing: Option<(i64, i64)> = tx
                .query_row(
                    "SELECT updated_at_ms, play_time_ms FROM stats_events WHERE event_uuid = ?1",
                    params![ev.event_uuid],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;

            let source_str = serde_json::to_value(ev.song_meta.source)?
                .as_str()
                .unwrap_or("youtube")
                .to_string();

            match existing {
                None => {
                    tx.execute(
                        r#"
                        INSERT INTO stats_events (
                            event_uuid, source_device_id, song_id, timestamp_ms,
                            play_time_ms, updated_at_ms, title, artist, album,
                            thumbnail_url, duration_ms, source
                        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
                        "#,
                        params![
                            ev.event_uuid,
                            ev.source_device_id,
                            ev.song_id,
                            ev.timestamp_ms as i64,
                            ev.play_time_ms as i64,
                            ev.updated_at_ms as i64,
                            ev.song_meta.title,
                            ev.song_meta.artist,
                            ev.song_meta.album,
                            ev.song_meta.thumbnail_url,
                            ev.song_meta.duration_ms as i64,
                            source_str,
                        ],
                    )?;
                    report.accepted_count += 1;
                }
                Some((old_updated, old_play_time)) => {
                    let new_updated = ev.updated_at_ms as i64;
                    let new_play_time = ev.play_time_ms as i64;
                    let should_update = new_updated > old_updated
                        || (new_updated == old_updated && new_play_time > old_play_time);
                    if should_update {
                        tx.execute(
                            r#"
                            UPDATE stats_events SET
                                source_device_id = ?2,
                                song_id = ?3,
                                timestamp_ms = ?4,
                                play_time_ms = ?5,
                                updated_at_ms = ?6,
                                title = ?7,
                                artist = ?8,
                                album = ?9,
                                thumbnail_url = ?10,
                                duration_ms = ?11,
                                source = ?12
                            WHERE event_uuid = ?1
                            "#,
                            params![
                                ev.event_uuid,
                                ev.source_device_id,
                                ev.song_id,
                                ev.timestamp_ms as i64,
                                new_play_time,
                                new_updated,
                                ev.song_meta.title,
                                ev.song_meta.artist,
                                ev.song_meta.album,
                                ev.song_meta.thumbnail_url,
                                ev.song_meta.duration_ms as i64,
                                source_str,
                            ],
                        )?;
                        report.updated_count += 1;
                    } else {
                        report.skipped_count += 1;
                    }
                }
            }
        }

        let total: i64 = tx.query_row("SELECT COUNT(*) FROM stats_events", [], |r| r.get(0))?;
        report.total_unified_events = total as u32;
        tx.commit()?;
        Ok(report)
    }

    pub fn events_since(
        &self,
        since_ms: u64,
        limit: u32,
    ) -> Result<Vec<ConnectStatsEvent>, CacheError> {
        let mut stmt = self.conn.prepare(
            r#"
            SELECT event_uuid, source_device_id, song_id, timestamp_ms,
                   play_time_ms, updated_at_ms, title, artist, album,
                   thumbnail_url, duration_ms, source
            FROM stats_events
            WHERE updated_at_ms >= ?1
            ORDER BY updated_at_ms ASC, event_uuid ASC
            LIMIT ?2
            "#,
        )?;
        let rows = stmt.query_map(params![since_ms as i64, limit as i64], |row| {
            let source_raw: String = row.get(11)?;
            let source: TrackSource = serde_json::from_value(serde_json::Value::String(source_raw))
                .unwrap_or(TrackSource::Youtube);
            Ok(ConnectStatsEvent {
                event_uuid: row.get(0)?,
                source_device_id: row.get(1)?,
                song_id: row.get(2)?,
                timestamp_ms: row.get::<_, i64>(3)?.max(0) as u64,
                play_time_ms: row.get::<_, i64>(4)?.max(0) as u64,
                updated_at_ms: row.get::<_, i64>(5)?.max(0) as u64,
                song_meta: ConnectStatsSongMeta {
                    title: row.get(6)?,
                    artist: row.get(7)?,
                    album: row.get(8)?,
                    thumbnail_url: row.get(9)?,
                    duration_ms: row.get::<_, i64>(10)?.max(0) as u64,
                    source,
                },
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn stats_totals(&self) -> Result<StatsSummaryTotals, CacheError> {
        let (total_play, total_count): (Option<i64>, i64) = self.conn.query_row(
            "SELECT SUM(play_time_ms), COUNT(*) FROM stats_events",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        Ok(StatsSummaryTotals {
            total_play_time_ms: total_play.unwrap_or(0).max(0) as u64,
            total_events: total_count.max(0) as u32,
        })
    }

    pub fn set_peer_cursor(&self, peer_device_id: &str, cursor_ms: u64) -> Result<(), CacheError> {
        self.conn.execute(
            r#"
            INSERT INTO peer_cursors (peer_device_id, cursor_ms)
            VALUES (?1, ?2)
            ON CONFLICT(peer_device_id) DO UPDATE SET cursor_ms = excluded.cursor_ms
            "#,
            params![peer_device_id, cursor_ms as i64],
        )?;
        Ok(())
    }

    pub fn get_peer_cursor(&self, peer_device_id: &str) -> Result<u64, CacheError> {
        let val: Option<i64> = self
            .conn
            .query_row(
                "SELECT cursor_ms FROM peer_cursors WHERE peer_device_id = ?1",
                params![peer_device_id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(val.unwrap_or(0).max(0) as u64)
    }

    pub fn upsert_cache_object(&self, obj: &CacheObjectRecord) -> Result<(), CacheError> {
        let source_str = serde_json::to_value(obj.source)?
            .as_str()
            .unwrap_or("youtube")
            .to_string();
        self.conn.execute(
            r#"
            INSERT INTO cache_objects (
                atid, track_id, source, mime_type, size_bytes, sha256,
                local_path, created_at_ms, last_accessed_at_ms, pinned
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
            ON CONFLICT(atid) DO UPDATE SET
                track_id = excluded.track_id,
                source = excluded.source,
                mime_type = excluded.mime_type,
                size_bytes = excluded.size_bytes,
                sha256 = excluded.sha256,
                local_path = excluded.local_path,
                last_accessed_at_ms = excluded.last_accessed_at_ms,
                pinned = excluded.pinned
            "#,
            params![
                obj.atid,
                obj.track_id,
                source_str,
                obj.mime_type,
                obj.size_bytes as i64,
                obj.sha256,
                obj.local_path,
                obj.created_at_ms as i64,
                obj.last_accessed_at_ms as i64,
                if obj.pinned { 1 } else { 0 },
            ],
        )?;
        Ok(())
    }

    pub fn get_cache_object(&self, atid: &str) -> Result<Option<CacheObjectRecord>, CacheError> {
        let rec = self
            .conn
            .query_row(
                r#"
                SELECT atid, track_id, source, mime_type, size_bytes, sha256,
                       local_path, created_at_ms, last_accessed_at_ms, pinned
                FROM cache_objects WHERE atid = ?1
                "#,
                params![atid],
                row_to_cache_object,
            )
            .optional()?;
        Ok(rec)
    }

    pub fn touch_cache_object(&self, atid: &str, accessed_at_ms: u64) -> Result<bool, CacheError> {
        let changed = self.conn.execute(
            "UPDATE cache_objects SET last_accessed_at_ms = ?2 WHERE atid = ?1",
            params![atid, accessed_at_ms as i64],
        )?;
        Ok(changed > 0)
    }

    pub fn total_cache_bytes(&self) -> Result<u64, CacheError> {
        let total: Option<i64> =
            self.conn
                .query_row("SELECT SUM(size_bytes) FROM cache_objects", [], |r| {
                    r.get(0)
                })?;
        Ok(total.unwrap_or(0).max(0) as u64)
    }

    /// Evicts unpinned objects in LRU order until total size <= `max_bytes`.
    /// Returns the evicted `atid` list.
    pub fn evict_lru(&mut self, max_bytes: u64) -> Result<Vec<String>, CacheError> {
        let mut total = self.total_cache_bytes()?;
        if total <= max_bytes {
            return Ok(Vec::new());
        }

        let tx = self.conn.transaction()?;
        let mut victims: Vec<(String, u64)> = Vec::new();
        {
            let mut stmt = tx.prepare(
                "SELECT atid, size_bytes FROM cache_objects WHERE pinned = 0 ORDER BY last_accessed_at_ms ASC",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?.max(0) as u64))
            })?;
            for row in rows {
                let (atid, size) = row?;
                victims.push((atid, size));
            }
        }

        let mut evicted = Vec::new();
        for (atid, size) in victims {
            if total <= max_bytes {
                break;
            }
            tx.execute("DELETE FROM cache_objects WHERE atid = ?1", params![atid])?;
            total = total.saturating_sub(size);
            evicted.push(atid);
        }
        tx.commit()?;
        Ok(evicted)
    }
}

fn row_to_cache_object(row: &rusqlite::Row<'_>) -> rusqlite::Result<CacheObjectRecord> {
    let source_raw: String = row.get(2)?;
    let source: TrackSource = serde_json::from_value(serde_json::Value::String(source_raw))
        .unwrap_or(TrackSource::Youtube);
    Ok(CacheObjectRecord {
        atid: row.get(0)?,
        track_id: row.get(1)?,
        source,
        mime_type: row.get(3)?,
        size_bytes: row.get::<_, i64>(4)?.max(0) as u64,
        sha256: row.get(5)?,
        local_path: row.get(6)?,
        created_at_ms: row.get::<_, i64>(7)?.max(0) as u64,
        last_accessed_at_ms: row.get::<_, i64>(8)?.max(0) as u64,
        pinned: row.get::<_, i64>(9)? != 0,
    })
}
