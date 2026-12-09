// ArchiveTune (2026)
// © Rukamori — github.com/rukamori
// GPL-3.0 License | Contributors: see git history

//! UniFFI bindings crate exposing ArchiveTune core, protocol, pairing, sync,
//! and cache APIs to Kotlin/Android.

use at_cache::{CacheObjectRecord, CacheStore};
use at_pair::{NoiseKeypair, Spake2Role, Spake2Session};
use at_proto::{
    ConnectStatsEvent, Endpoint, PlaybackState, parse_connect_pairing_input, rank_endpoints,
};
use at_sync::{ClockSync, QueueCrdt, QueueOp, schedule_handoff};
use std::sync::{Arc, Mutex};

uniffi::setup_scaffolding!();

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum FfiError {
    #[error("Invalid input or JSON: {msg}")]
    InvalidInput { msg: String },
    #[error("Internal error: {msg}")]
    Internal { msg: String },
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiNoiseKeypair {
    pub public_key_hex: String,
    pub private_key_hex: String,
    pub fingerprint: String,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiPairingUriData {
    pub host: String,
    pub port: u16,
    pub pin: String,
}

#[uniffi::export]
pub fn core_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

#[uniffi::export]
pub fn normalize_track_title(title: String) -> String {
    at_core::normalize_title(&title)
}

#[uniffi::export]
pub fn score_track_match(
    query_title: String,
    query_artist: String,
    candidate_title: String,
    candidate_artist: String,
    wanted_duration_ms: Option<i64>,
    candidate_duration_ms: Option<i64>,
) -> i32 {
    let artists = [query_artist.as_str()];
    at_core::score(
        &query_title,
        &artists,
        &candidate_title,
        &candidate_artist,
        wanted_duration_ms,
        candidate_duration_ms,
    )
}

#[uniffi::export]
pub fn romanize_text(text: String) -> String {
    match at_core::romanization::detect_dominant_language(&text) {
        "ko" => at_core::romanization::romanize_korean(&text),
        "hi" => at_core::romanization::romanize_hindi(&text),
        "ru" | "uk" | "bg" | "sr" | "be" => at_core::romanization::romanize_cyrillic(&text),
        "el" => at_core::romanization::romanize_greek(&text),
        "ja" => {
            let kata = at_core::romanization::hiragana_to_katakana(&text);
            at_core::romanization::katakana_to_romaji(&kata, None)
        }
        _ => text,
    }
}

#[uniffi::export]
pub fn merge_remote_history_json(
    youtube_items_json: String,
    spotify_items_json: String,
) -> Result<String, FfiError> {
    let youtube_items: Vec<at_core::RemoteHistoryItem> = serde_json::from_str(&youtube_items_json)
        .map_err(|e| FfiError::InvalidInput { msg: e.to_string() })?;
    let spotify_items: Vec<at_core::RemoteHistoryItem> = serde_json::from_str(&spotify_items_json)
        .map_err(|e| FfiError::InvalidInput { msg: e.to_string() })?;
    let merged = at_core::merge_remote_history(&youtube_items, &spotify_items);
    serde_json::to_string(&merged).map_err(|e| FfiError::Internal { msg: e.to_string() })
}

#[uniffi::export]
pub fn aggregate_unified_stats_json(
    local_events_json: String,
    remote_items_json: String,
    window_start_ms: u64,
    window_end_ms: u64,
) -> Result<String, FfiError> {
    let local_events: Vec<at_core::HistoryPlayEvent> = serde_json::from_str(&local_events_json)
        .map_err(|e| FfiError::InvalidInput { msg: e.to_string() })?;
    let remote_items: Vec<at_core::RemoteHistoryItem> = serde_json::from_str(&remote_items_json)
        .map_err(|e| FfiError::InvalidInput { msg: e.to_string() })?;
    let stats = at_core::aggregate_unified_stats(
        &local_events,
        &remote_items,
        window_start_ms,
        window_end_ms,
    );
    serde_json::to_string(&stats).map_err(|e| FfiError::Internal { msg: e.to_string() })
}

#[uniffi::export]
pub fn normalize_history_track_key(title: String, artist: String) -> String {
    at_core::canonical_track_key(&title, &artist)
}

#[uniffi::export]
pub fn parse_pairing_uri(raw_input: String) -> Option<FfiPairingUriData> {
    parse_connect_pairing_input(&raw_input).map(|d| FfiPairingUriData {
        host: d.host,
        port: d.port,
        pin: d.pin,
    })
}

#[uniffi::export]
pub fn compute_effective_position(
    playback_state_json: String,
    now_local_ms: u64,
    clock_offset_ms: i64,
) -> Result<u64, FfiError> {
    let state: PlaybackState = serde_json::from_str(&playback_state_json)
        .map_err(|e| FfiError::InvalidInput { msg: e.to_string() })?;
    Ok(at_proto::compute_effective_position_ms(
        &state,
        now_local_ms,
        clock_offset_ms,
    ))
}

#[uniffi::export]
pub fn rank_connect_endpoints(endpoints_json: String) -> Result<String, FfiError> {
    let eps: Vec<Endpoint> = serde_json::from_str(&endpoints_json)
        .map_err(|e| FfiError::InvalidInput { msg: e.to_string() })?;
    let ranked = rank_endpoints(&eps);
    serde_json::to_string(&ranked).map_err(|e| FfiError::Internal { msg: e.to_string() })
}

#[uniffi::export]
pub fn generate_noise_keypair() -> Result<FfiNoiseKeypair, FfiError> {
    let kp = NoiseKeypair::generate().map_err(|e| FfiError::Internal { msg: e.to_string() })?;
    Ok(FfiNoiseKeypair {
        public_key_hex: hex::encode(kp.public_key),
        private_key_hex: hex::encode(kp.private_key),
        fingerprint: kp.fingerprint(),
    })
}

#[uniffi::export]
pub fn spake2_roundtrip_derive_key(
    pin: String,
    initiator_id: String,
    responder_id: String,
) -> Result<String, FfiError> {
    let a = Spake2Session::start(Spake2Role::Initiator, &pin, &initiator_id, &responder_id);
    let b = Spake2Session::start(Spake2Role::Responder, &pin, &initiator_id, &responder_id);
    let msg_a = a.outbound_message().to_vec();
    let msg_b = b.outbound_message().to_vec();
    let key_a = a
        .finish(&msg_b)
        .map_err(|e| FfiError::Internal { msg: e.to_string() })?;
    let key_b = b
        .finish(&msg_a)
        .map_err(|e| FfiError::Internal { msg: e.to_string() })?;
    if key_a != key_b {
        return Err(FfiError::Internal {
            msg: "SPAKE2 key mismatch".to_string(),
        });
    }
    Ok(hex::encode(key_a))
}

#[derive(uniffi::Object)]
pub struct FfiQueueCrdt {
    inner: Mutex<QueueCrdt>,
}

#[uniffi::export]
impl FfiQueueCrdt {
    #[uniffi::constructor]
    pub fn new(peer_id: String) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(QueueCrdt::new(peer_id)),
        })
    }

    pub fn local_insert(
        &self,
        item_id: String,
        after_item_id: Option<String>,
        track_json: String,
    ) -> Result<String, FfiError> {
        let track = serde_json::from_str(&track_json)
            .map_err(|e| FfiError::InvalidInput { msg: e.to_string() })?;
        let mut guard = self
            .inner
            .lock()
            .map_err(|e| FfiError::Internal { msg: e.to_string() })?;
        let op = guard.local_insert(item_id, after_item_id, track);
        serde_json::to_string(&op).map_err(|e| FfiError::Internal { msg: e.to_string() })
    }

    pub fn apply_op_json(&self, op_json: String) -> Result<bool, FfiError> {
        let op: QueueOp = serde_json::from_str(&op_json)
            .map_err(|e| FfiError::InvalidInput { msg: e.to_string() })?;
        let mut guard = self
            .inner
            .lock()
            .map_err(|e| FfiError::Internal { msg: e.to_string() })?;
        Ok(guard.apply(op))
    }

    pub fn materialize_json(&self) -> Result<String, FfiError> {
        let guard = self
            .inner
            .lock()
            .map_err(|e| FfiError::Internal { msg: e.to_string() })?;
        let items = guard.materialize();
        serde_json::to_string(&items).map_err(|e| FfiError::Internal { msg: e.to_string() })
    }
}

#[derive(uniffi::Object)]
pub struct FfiClockSync {
    inner: Mutex<ClockSync>,
}

#[uniffi::export]
impl FfiClockSync {
    #[uniffi::constructor]
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(ClockSync::default()),
        })
    }

    pub fn record_ws_pong(
        &self,
        client_sent_at_ms: u64,
        server_time_ms: u64,
        client_recv_at_ms: u64,
    ) -> Result<i64, FfiError> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|e| FfiError::Internal { msg: e.to_string() })?;
        Ok(guard
            .record_ws_pong(client_sent_at_ms, server_time_ms, client_recv_at_ms)
            .offset_ms)
    }

    pub fn estimated_offset_ms(&self) -> Result<i64, FfiError> {
        let guard = self
            .inner
            .lock()
            .map_err(|e| FfiError::Internal { msg: e.to_string() })?;
        Ok(guard.estimated_offset_ms())
    }

    pub fn schedule_handoff_json(
        &self,
        now_local_ms: u64,
        min_lead_ms: u64,
    ) -> Result<String, FfiError> {
        let guard = self
            .inner
            .lock()
            .map_err(|e| FfiError::Internal { msg: e.to_string() })?;
        let plan = schedule_handoff(now_local_ms, &guard, min_lead_ms);
        serde_json::to_string(&plan).map_err(|e| FfiError::Internal { msg: e.to_string() })
    }
}

#[derive(uniffi::Object)]
pub struct FfiCacheStore {
    inner: Mutex<CacheStore>,
}

#[uniffi::export]
impl FfiCacheStore {
    #[uniffi::constructor]
    pub fn open(path: String) -> Result<Arc<Self>, FfiError> {
        let store =
            CacheStore::open(path).map_err(|e| FfiError::Internal { msg: e.to_string() })?;
        Ok(Arc::new(Self {
            inner: Mutex::new(store),
        }))
    }

    #[uniffi::constructor]
    pub fn open_in_memory() -> Result<Arc<Self>, FfiError> {
        let store =
            CacheStore::open_in_memory().map_err(|e| FfiError::Internal { msg: e.to_string() })?;
        Ok(Arc::new(Self {
            inner: Mutex::new(store),
        }))
    }

    pub fn merge_stats_json(&self, events_json: String) -> Result<String, FfiError> {
        let events: Vec<ConnectStatsEvent> = serde_json::from_str(&events_json)
            .map_err(|e| FfiError::InvalidInput { msg: e.to_string() })?;
        let mut guard = self
            .inner
            .lock()
            .map_err(|e| FfiError::Internal { msg: e.to_string() })?;
        let report = guard
            .merge_stats_events(&events)
            .map_err(|e| FfiError::Internal { msg: e.to_string() })?;
        serde_json::to_string(&report).map_err(|e| FfiError::Internal { msg: e.to_string() })
    }

    pub fn upsert_cache_object_json(&self, record_json: String) -> Result<(), FfiError> {
        let rec: CacheObjectRecord = serde_json::from_str(&record_json)
            .map_err(|e| FfiError::InvalidInput { msg: e.to_string() })?;
        let guard = self
            .inner
            .lock()
            .map_err(|e| FfiError::Internal { msg: e.to_string() })?;
        guard
            .upsert_cache_object(&rec)
            .map_err(|e| FfiError::Internal { msg: e.to_string() })
    }
}
