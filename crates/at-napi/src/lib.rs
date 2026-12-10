// ArchiveTune (2026)
// © Rukamori — github.com/rukamori
// GPL-3.0 License | Contributors: see git history

//! Node/Electron (`napi-rs`) bindings exposing `at-core`, `at-proto`, `at-pair`,
//! `at-sync`, and `at-cache` to ArchiveTune Desktop.

use at_cache::{CacheObjectRecord, CacheStore};
use at_pair::{NoiseKeypair, Spake2Role, Spake2Session};
use at_proto::{
    ConnectStatsEvent, Endpoint, PlaybackState, export_typescript_types,
    parse_connect_pairing_input, rank_endpoints,
};
use at_sync::{ClockSync, QueueCrdt, QueueOp, schedule_handoff};
use napi::bindgen_prelude::*;
use napi_derive::napi;
use std::sync::Mutex;

#[napi]
pub fn core_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

// --- at-core ---

#[napi]
pub fn normalize_track_title(title: String) -> String {
    at_core::normalize_title(&title)
}

#[napi]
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

#[napi]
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

#[napi]
pub fn merge_remote_history_json(
    youtube_items_json: String,
    spotify_items_json: String,
) -> Result<String> {
    let youtube_items: Vec<at_core::RemoteHistoryItem> =
        serde_json::from_str(&youtube_items_json).map_err(|e| Error::from_reason(e.to_string()))?;
    let spotify_items: Vec<at_core::RemoteHistoryItem> =
        serde_json::from_str(&spotify_items_json).map_err(|e| Error::from_reason(e.to_string()))?;
    let merged = at_core::merge_remote_history(&youtube_items, &spotify_items);
    serde_json::to_string(&merged).map_err(|e| Error::from_reason(e.to_string()))
}

#[napi]
pub fn aggregate_unified_stats_json(
    local_events_json: String,
    remote_items_json: String,
    window_start_ms: i64,
    window_end_ms: i64,
) -> Result<String> {
    let local_events: Vec<at_core::HistoryPlayEvent> =
        serde_json::from_str(&local_events_json).map_err(|e| Error::from_reason(e.to_string()))?;
    let remote_items: Vec<at_core::RemoteHistoryItem> =
        serde_json::from_str(&remote_items_json).map_err(|e| Error::from_reason(e.to_string()))?;
    let stats = at_core::aggregate_unified_stats(
        &local_events,
        &remote_items,
        window_start_ms.max(0) as u64,
        window_end_ms.max(0) as u64,
    );
    serde_json::to_string(&stats).map_err(|e| Error::from_reason(e.to_string()))
}

#[napi(object)]
pub struct NapiLyricInterval {
    pub start_ms: u32,
    pub end_ms: u32,
}

#[napi(object)]
pub struct NapiLyricsAlignResult {
    pub tempo_ratio: f64,
    pub offset_ms: i32,
    pub confidence: f64,
}

#[napi]
pub fn align_lyrics_to_audio(
    samples: Float32Array,
    sample_rate: u32,
    intervals: Vec<NapiLyricInterval>,
    track_duration_ms: u32,
    initial_tempo_ratio: Option<f64>,
) -> NapiLyricsAlignResult {
    let core_intervals: Vec<at_core::LyricIntervalMs> = intervals
        .into_iter()
        .map(|iv| at_core::LyricIntervalMs {
            start_ms: iv.start_ms,
            end_ms: iv.end_ms,
        })
        .collect();
    let res = at_core::align_lyrics_to_audio(
        samples.as_ref(),
        sample_rate,
        &core_intervals,
        track_duration_ms,
        initial_tempo_ratio,
    );
    NapiLyricsAlignResult {
        tempo_ratio: res.tempo_ratio,
        offset_ms: res.offset_ms,
        confidence: res.confidence,
    }
}

#[napi]
pub fn normalize_history_track_key(title: String, artist: String) -> String {
    at_core::canonical_track_key(&title, &artist)
}

// --- at-proto ---

#[napi]
pub fn export_connect_ts_types() -> String {
    export_typescript_types()
}

#[napi]
pub fn parse_pairing_uri(raw_input: String) -> Result<Option<String>> {
    let parsed = parse_connect_pairing_input(&raw_input);
    match parsed {
        Some(data) => Ok(Some(
            serde_json::to_string(&data).map_err(|e| Error::from_reason(e.to_string()))?,
        )),
        None => Ok(None),
    }
}

#[napi]
pub fn compute_effective_position(
    playback_state_json: String,
    now_local_ms: i64,
    clock_offset_ms: i64,
) -> Result<i64> {
    let state: PlaybackState = serde_json::from_str(&playback_state_json)
        .map_err(|e| Error::from_reason(e.to_string()))?;
    Ok(
        at_proto::compute_effective_position_ms(&state, now_local_ms.max(0) as u64, clock_offset_ms)
            as i64,
    )
}

#[napi]
pub fn rank_connect_endpoints(endpoints_json: String) -> Result<String> {
    let eps: Vec<Endpoint> =
        serde_json::from_str(&endpoints_json).map_err(|e| Error::from_reason(e.to_string()))?;
    let ranked = rank_endpoints(&eps);
    serde_json::to_string(&ranked).map_err(|e| Error::from_reason(e.to_string()))
}

// --- at-pair ---

#[napi(object)]
pub struct JsNoiseKeypair {
    pub public_key_hex: String,
    pub private_key_hex: String,
    pub fingerprint: String,
}

#[napi]
pub fn generate_noise_keypair() -> Result<JsNoiseKeypair> {
    let kp = NoiseKeypair::generate().map_err(|e| Error::from_reason(e.to_string()))?;
    Ok(JsNoiseKeypair {
        public_key_hex: hex::encode(kp.public_key),
        private_key_hex: hex::encode(kp.private_key),
        fingerprint: kp.fingerprint(),
    })
}

#[napi]
pub fn spake2_roundtrip_derive_key(
    pin: String,
    initiator_id: String,
    responder_id: String,
) -> Result<String> {
    let a = Spake2Session::start(Spake2Role::Initiator, &pin, &initiator_id, &responder_id);
    let b = Spake2Session::start(Spake2Role::Responder, &pin, &initiator_id, &responder_id);
    let msg_a = a.outbound_message().to_vec();
    let msg_b = b.outbound_message().to_vec();
    let key_a = a
        .finish(&msg_b)
        .map_err(|e| Error::from_reason(e.to_string()))?;
    let key_b = b
        .finish(&msg_a)
        .map_err(|e| Error::from_reason(e.to_string()))?;
    if key_a != key_b {
        return Err(Error::from_reason("SPAKE2 key mismatch"));
    }
    Ok(hex::encode(key_a))
}

// --- at-sync ---

#[napi]
pub struct QueueCrdtHandle {
    inner: Mutex<QueueCrdt>,
}

#[napi]
impl QueueCrdtHandle {
    #[napi(constructor)]
    pub fn new(peer_id: String) -> Self {
        Self {
            inner: Mutex::new(QueueCrdt::new(peer_id)),
        }
    }

    #[napi]
    pub fn local_insert(
        &self,
        item_id: String,
        after_item_id: Option<String>,
        track_json: String,
    ) -> Result<String> {
        let track =
            serde_json::from_str(&track_json).map_err(|e| Error::from_reason(e.to_string()))?;
        let mut guard = self
            .inner
            .lock()
            .map_err(|e| Error::from_reason(e.to_string()))?;
        let op = guard.local_insert(item_id, after_item_id, track);
        serde_json::to_string(&op).map_err(|e| Error::from_reason(e.to_string()))
    }

    #[napi]
    pub fn local_move(&self, item_id: String, after_item_id: Option<String>) -> Result<String> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|e| Error::from_reason(e.to_string()))?;
        let op = guard.local_move(item_id, after_item_id);
        serde_json::to_string(&op).map_err(|e| Error::from_reason(e.to_string()))
    }

    #[napi]
    pub fn local_remove(&self, item_id: String) -> Result<String> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|e| Error::from_reason(e.to_string()))?;
        let op = guard.local_remove(item_id);
        serde_json::to_string(&op).map_err(|e| Error::from_reason(e.to_string()))
    }

    #[napi]
    pub fn apply_op_json(&self, op_json: String) -> Result<bool> {
        let op: QueueOp =
            serde_json::from_str(&op_json).map_err(|e| Error::from_reason(e.to_string()))?;
        let mut guard = self
            .inner
            .lock()
            .map_err(|e| Error::from_reason(e.to_string()))?;
        Ok(guard.apply(op))
    }

    #[napi]
    pub fn materialize_json(&self) -> Result<String> {
        let guard = self
            .inner
            .lock()
            .map_err(|e| Error::from_reason(e.to_string()))?;
        let items = guard.materialize();
        serde_json::to_string(&items).map_err(|e| Error::from_reason(e.to_string()))
    }
}

#[napi]
pub struct ClockSyncHandle {
    inner: Mutex<ClockSync>,
}

#[napi]
impl ClockSyncHandle {
    #[napi(constructor)]
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(ClockSync::default()),
        }
    }

    #[napi]
    pub fn record_ws_pong(
        &self,
        client_sent_at_ms: i64,
        server_time_ms: i64,
        client_recv_at_ms: i64,
    ) -> Result<i64> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|e| Error::from_reason(e.to_string()))?;
        let sample = guard.record_ws_pong(
            client_sent_at_ms.max(0) as u64,
            server_time_ms.max(0) as u64,
            client_recv_at_ms.max(0) as u64,
        );
        Ok(sample.offset_ms)
    }

    #[napi]
    pub fn estimated_offset_ms(&self) -> Result<i64> {
        let guard = self
            .inner
            .lock()
            .map_err(|e| Error::from_reason(e.to_string()))?;
        Ok(guard.estimated_offset_ms())
    }

    #[napi]
    pub fn schedule_handoff_json(&self, now_local_ms: i64, min_lead_ms: i64) -> Result<String> {
        let guard = self
            .inner
            .lock()
            .map_err(|e| Error::from_reason(e.to_string()))?;
        let plan = schedule_handoff(
            now_local_ms.max(0) as u64,
            &guard,
            min_lead_ms.max(0) as u64,
        );
        serde_json::to_string(&plan).map_err(|e| Error::from_reason(e.to_string()))
    }
}

impl Default for ClockSyncHandle {
    fn default() -> Self {
        Self::new()
    }
}

// --- at-cache ---

#[napi]
pub struct CacheStoreHandle {
    inner: Mutex<CacheStore>,
}

#[napi]
impl CacheStoreHandle {
    #[napi(factory)]
    pub fn open(path: String) -> Result<Self> {
        let store = CacheStore::open(path).map_err(|e| Error::from_reason(e.to_string()))?;
        Ok(Self {
            inner: Mutex::new(store),
        })
    }

    #[napi(factory)]
    pub fn open_in_memory() -> Result<Self> {
        let store = CacheStore::open_in_memory().map_err(|e| Error::from_reason(e.to_string()))?;
        Ok(Self {
            inner: Mutex::new(store),
        })
    }

    #[napi]
    pub fn merge_stats_json(&self, events_json: String) -> Result<String> {
        let events: Vec<ConnectStatsEvent> =
            serde_json::from_str(&events_json).map_err(|e| Error::from_reason(e.to_string()))?;
        let mut guard = self
            .inner
            .lock()
            .map_err(|e| Error::from_reason(e.to_string()))?;
        let report = guard
            .merge_stats_events(&events)
            .map_err(|e| Error::from_reason(e.to_string()))?;
        serde_json::to_string(&report).map_err(|e| Error::from_reason(e.to_string()))
    }

    #[napi]
    pub fn events_since_json(&self, since_ms: i64, limit: u32) -> Result<String> {
        let guard = self
            .inner
            .lock()
            .map_err(|e| Error::from_reason(e.to_string()))?;
        let events = guard
            .events_since(since_ms.max(0) as u64, limit)
            .map_err(|e| Error::from_reason(e.to_string()))?;
        serde_json::to_string(&events).map_err(|e| Error::from_reason(e.to_string()))
    }

    #[napi]
    pub fn upsert_cache_object_json(&self, record_json: String) -> Result<()> {
        let rec: CacheObjectRecord =
            serde_json::from_str(&record_json).map_err(|e| Error::from_reason(e.to_string()))?;
        let guard = self
            .inner
            .lock()
            .map_err(|e| Error::from_reason(e.to_string()))?;
        guard
            .upsert_cache_object(&rec)
            .map_err(|e| Error::from_reason(e.to_string()))
    }

    #[napi]
    pub fn evict_lru(&self, max_bytes: i64) -> Result<Vec<String>> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|e| Error::from_reason(e.to_string()))?;
        guard
            .evict_lru(max_bytes.max(0) as u64)
            .map_err(|e| Error::from_reason(e.to_string()))
    }
}
