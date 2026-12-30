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
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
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
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let mut report = MergeReport::default();

        {
            let mut select_stmt = tx.prepare_cached(
                "SELECT event_uuid, source_device_id, song_id, timestamp_ms,
                        play_time_ms, updated_at_ms, title, artist, album,
                        thumbnail_url, duration_ms, source
                 FROM stats_events WHERE event_uuid = ?1",
            )?;
            let mut insert_stmt = tx.prepare_cached(
                r#"
                INSERT OR IGNORE INTO stats_events (
                    event_uuid, source_device_id, song_id, timestamp_ms,
                    play_time_ms, updated_at_ms, title, artist, album,
                    thumbnail_url, duration_ms, source
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
                "#,
            )?;
            let mut update_stmt = tx.prepare_cached(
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
            )?;

            for ev in events {
                let source_str = track_source_as_str(ev.song_meta.source);
                let inserted = insert_stmt.execute(params![
                    ev.event_uuid,
                    ev.source_device_id,
                    ev.song_id,
                    ev.timestamp_ms,
                    ev.play_time_ms,
                    ev.updated_at_ms,
                    ev.song_meta.title,
                    ev.song_meta.artist,
                    ev.song_meta.album,
                    ev.song_meta.thumbnail_url,
                    ev.song_meta.duration_ms,
                    source_str,
                ])?;
                if inserted > 0 {
                    report.accepted_count += 1;
                    continue;
                }

                let existing: Option<ConnectStatsEvent> = select_stmt
                    .query_row(params![ev.event_uuid], row_to_event)
                    .optional()?;
                if let Some(old) = existing {
                    // Resolve equal time and playback counters identically on every replica.
                    let should_update = (ev.updated_at_ms, ev.play_time_ms, ev)
                        > (old.updated_at_ms, old.play_time_ms, &old);
                    if should_update {
                        update_stmt.execute(params![
                            ev.event_uuid,
                            ev.source_device_id,
                            ev.song_id,
                            ev.timestamp_ms,
                            ev.play_time_ms,
                            ev.updated_at_ms,
                            ev.song_meta.title,
                            ev.song_meta.artist,
                            ev.song_meta.album,
                            ev.song_meta.thumbnail_url,
                            ev.song_meta.duration_ms,
                            source_str,
                        ])?;
                        report.updated_count += 1;
                    } else {
                        report.skipped_count += 1;
                    }
                }
            }
        }

        let total: i64 = tx.query_row("SELECT COUNT(*) FROM stats_events", [], |r| r.get(0))?;
        report.total_unified_events = u32::try_from(total).unwrap_or(u32::MAX);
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
        let rows = stmt.query_map(params![since_ms, limit], row_to_event)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn stats_totals(&self) -> Result<StatsSummaryTotals, CacheError> {
        let mut stmt = self.conn.prepare("SELECT play_time_ms FROM stats_events")?;
        let mut totals = StatsSummaryTotals {
            total_play_time_ms: 0,
            total_events: 0,
        };
        for play in stmt.query_map([], |row| row.get::<_, u64>(0))? {
            totals.total_play_time_ms = totals.total_play_time_ms.saturating_add(play?);
            totals.total_events = totals.total_events.saturating_add(1);
        }
        Ok(totals)
    }

    pub fn set_peer_cursor(&self, peer_device_id: &str, cursor_ms: u64) -> Result<(), CacheError> {
        self.conn.execute(
            r#"
            INSERT INTO peer_cursors (peer_device_id, cursor_ms)
            VALUES (?1, ?2)
            ON CONFLICT(peer_device_id) DO UPDATE SET cursor_ms = excluded.cursor_ms
            "#,
            params![peer_device_id, cursor_ms],
        )?;
        Ok(())
    }

    pub fn get_peer_cursor(&self, peer_device_id: &str) -> Result<u64, CacheError> {
        let val: Option<u64> = self
            .conn
            .query_row(
                "SELECT cursor_ms FROM peer_cursors WHERE peer_device_id = ?1",
                params![peer_device_id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(val.unwrap_or(0))
    }

    pub fn upsert_cache_object(&self, obj: &CacheObjectRecord) -> Result<(), CacheError> {
        let source_str = track_source_as_str(obj.source);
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
                last_accessed_at_ms = MAX(cache_objects.last_accessed_at_ms, excluded.last_accessed_at_ms),
                pinned = excluded.pinned
            "#,
            params![
                obj.atid,
                obj.track_id,
                source_str,
                obj.mime_type,
                obj.size_bytes,
                obj.sha256,
                obj.local_path,
                obj.created_at_ms,
                obj.last_accessed_at_ms,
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
            "UPDATE cache_objects SET last_accessed_at_ms = MAX(last_accessed_at_ms, ?2) WHERE atid = ?1",
            params![atid, accessed_at_ms],
        )?;
        Ok(changed > 0)
    }

    pub fn total_cache_bytes(&self) -> Result<u64, CacheError> {
        Ok(cache_bytes(&self.conn)?.min(u64::MAX as u128) as u64)
    }

    /// Evicts unpinned objects in LRU order until total size <= `max_bytes`.
    pub fn evict_lru(&mut self, max_bytes: u64) -> Result<Vec<String>, CacheError> {
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let mut total = cache_bytes(&tx)?;
        let mut evicted = Vec::new();
        if total > max_bytes as u128 {
            let mut stmt = tx.prepare(
                "SELECT atid, size_bytes FROM cache_objects WHERE pinned = 0 ORDER BY last_accessed_at_ms, atid",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                evicted.push(row.get::<_, String>(0)?);
                total -= row.get::<_, u64>(1)? as u128;
                if total <= max_bytes as u128 {
                    break;
                }
            }
        }
        if !evicted.is_empty() {
            for chunk in evicted.chunks(500) {
                let mut sql = String::from("DELETE FROM cache_objects WHERE atid IN (");
                for i in 0..chunk.len() {
                    if i > 0 {
                        sql.push(',');
                    }
                    sql.push('?');
                }
                sql.push(')');
                tx.execute(&sql, rusqlite::params_from_iter(chunk.iter()))?;
            }
        }
        tx.commit()?;
        Ok(evicted)
    }
}

// SQLite SUM overflows signed integers even for valid individual sizes.
fn cache_bytes(conn: &Connection) -> rusqlite::Result<u128> {
    let mut stmt = conn.prepare("SELECT size_bytes FROM cache_objects")?;
    let mut total = 0u128;
    for size in stmt.query_map([], |row| row.get::<_, u64>(0))? {
        total += size? as u128;
    }
    Ok(total)
}

fn track_source_as_str(source: TrackSource) -> &'static str {
    match source {
        TrackSource::Youtube => "youtube",
        TrackSource::Spotify => "spotify",
        TrackSource::Local => "local",
        TrackSource::Soundcloud => "soundcloud",
        TrackSource::Tidal => "tidal",
        TrackSource::Qobuz => "qobuz",
        TrackSource::Deezer => "deezer",
        TrackSource::Jiosaavn => "jiosaavn",
        TrackSource::Apple => "apple",
    }
}

fn track_source_from_str(raw: &str) -> Option<TrackSource> {
    match raw {
        "youtube" => Some(TrackSource::Youtube),
        "spotify" => Some(TrackSource::Spotify),
        "local" => Some(TrackSource::Local),
        "soundcloud" => Some(TrackSource::Soundcloud),
        "tidal" => Some(TrackSource::Tidal),
        "qobuz" => Some(TrackSource::Qobuz),
        "deezer" => Some(TrackSource::Deezer),
        "jiosaavn" => Some(TrackSource::Jiosaavn),
        "apple" => Some(TrackSource::Apple),
        _ => None,
    }
}

fn read_source(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<TrackSource> {
    let raw = row.get_ref(index)?.as_str()?;
    track_source_from_str(raw).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            index,
            rusqlite::types::Type::Text,
            format!("unknown track source: {raw}").into(),
        )
    })
}

fn row_to_event(row: &rusqlite::Row<'_>) -> rusqlite::Result<ConnectStatsEvent> {
    let source = read_source(row, 11)?;
    Ok(ConnectStatsEvent {
        event_uuid: row.get(0)?,
        source_device_id: row.get(1)?,
        song_id: row.get(2)?,
        timestamp_ms: row.get(3)?,
        play_time_ms: row.get(4)?,
        updated_at_ms: row.get(5)?,
        song_meta: ConnectStatsSongMeta {
            title: row.get(6)?,
            artist: row.get(7)?,
            album: row.get(8)?,
            thumbnail_url: row.get(9)?,
            duration_ms: row.get(10)?,
            source,
        },
    })
}

fn row_to_cache_object(row: &rusqlite::Row<'_>) -> rusqlite::Result<CacheObjectRecord> {
    let source = read_source(row, 2)?;
    Ok(CacheObjectRecord {
        atid: row.get(0)?,
        track_id: row.get(1)?,
        source,
        mime_type: row.get(3)?,
        size_bytes: row.get(4)?,
        sha256: row.get(5)?,
        local_path: row.get(6)?,
        created_at_ms: row.get(7)?,
        last_accessed_at_ms: row.get(8)?,
        pinned: row.get::<_, i64>(9)? != 0,
    })
}

#[test]
fn corrupted_rows_are_not_reinterpreted_as_valid_metadata() {
    let mut db = CacheStore::open_in_memory().unwrap();
    db.conn
        .execute_batch(
            "INSERT INTO cache_objects VALUES ('a','t','bogus','audio',1,'hash','path',0,0,0);
 INSERT INTO cache_objects VALUES ('b','t','youtube','audio',-1,'hash','path',0,0,0);",
        )
        .unwrap();
    assert!(db.get_cache_object("a").is_err());
    assert!(db.get_cache_object("b").is_err());
    assert!(db.evict_lru(0).is_err());
    assert_eq!(
        db.conn
            .query_row("SELECT COUNT(*) FROM cache_objects", [], |row| row
                .get::<_, usize>(0))
            .unwrap(),
        2
    );
}
