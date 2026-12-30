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
use std::path::Path;
use std::sync::{Arc, Mutex};

uniffi::setup_scaffolding!();

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum FfiError {
    #[error("Invalid input or JSON: {msg}")]
    InvalidInput { msg: String },
    #[error("Internal error: {msg}")]
    Internal { msg: String },
}

#[derive(Clone, uniffi::Record)]
pub struct FfiNoiseKeypair {
    pub public_key_hex: String,
    pub private_key_hex: String,
    pub fingerprint: String,
}

impl std::fmt::Debug for FfiNoiseKeypair {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FfiNoiseKeypair")
            .field("fingerprint", &self.fingerprint)
            .finish_non_exhaustive()
    }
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
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let op = guard.local_insert(item_id, after_item_id, track);
        serde_json::to_string(&op).map_err(|e| FfiError::Internal { msg: e.to_string() })
    }

    pub fn apply_op_json(&self, op_json: String) -> Result<bool, FfiError> {
        let op: QueueOp = serde_json::from_str(&op_json)
            .map_err(|e| FfiError::InvalidInput { msg: e.to_string() })?;
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        Ok(guard.apply(op))
    }

    pub fn materialize_json(&self) -> Result<String, FfiError> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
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
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        Ok(guard
            .record_ws_pong(client_sent_at_ms, server_time_ms, client_recv_at_ms)
            .offset_ms)
    }

    pub fn estimated_offset_ms(&self) -> Result<i64, FfiError> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        Ok(guard.estimated_offset_ms())
    }

    pub fn schedule_handoff_json(
        &self,
        now_local_ms: u64,
        min_lead_ms: u64,
    ) -> Result<String, FfiError> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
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
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let report = guard
            .merge_stats_events(&events)
            .map_err(|e| FfiError::Internal { msg: e.to_string() })?;
        serde_json::to_string(&report).map_err(|e| FfiError::Internal { msg: e.to_string() })
    }

    pub fn upsert_cache_object_json(&self, record_json: String) -> Result<(), FfiError> {
        let rec: CacheObjectRecord = serde_json::from_str(&record_json)
            .map_err(|e| FfiError::InvalidInput { msg: e.to_string() })?;
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .upsert_cache_object(&rec)
            .map_err(|e| FfiError::Internal { msg: e.to_string() })
    }
}

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum AtCoreError {
    #[error("Invalid input: {msg}")]
    InvalidInput { msg: String },
    #[error("I/O error: {msg}")]
    Io { msg: String },
    #[error("Unsupported format: {msg}")]
    UnsupportedFormat { msg: String },
    #[error("Corrupt container: {msg}")]
    CorruptContainer { msg: String },
    #[error("Decode failure: {msg}")]
    Decode { msg: String },
    #[error("Internal error: {msg}")]
    Internal { msg: String },
}

impl From<at_core::AuditError> for AtCoreError {
    fn from(err: at_core::AuditError) -> Self {
        match err {
            at_core::AuditError::InvalidInput(msg) => Self::InvalidInput { msg },
            at_core::AuditError::Io(msg) => Self::Io { msg },
            at_core::AuditError::Decode(msg) => Self::Decode { msg },
        }
    }
}

impl From<at_core::MetadataError> for AtCoreError {
    fn from(err: at_core::MetadataError) -> Self {
        match err {
            at_core::MetadataError::InvalidFlac(msg) => Self::CorruptContainer { msg },
            at_core::MetadataError::Io(msg) => Self::Io { msg },
        }
    }
}

impl From<at_core::RemuxError> for AtCoreError {
    fn from(err: at_core::RemuxError) -> Self {
        match err {
            at_core::RemuxError::InvalidInput(msg) => Self::InvalidInput { msg },
            at_core::RemuxError::UnsupportedFormat(msg) => Self::UnsupportedFormat { msg },
            at_core::RemuxError::CorruptContainer(msg) => Self::CorruptContainer { msg },
            at_core::RemuxError::Decode(msg) => Self::Decode { msg },
            at_core::RemuxError::Io(msg) => Self::Io { msg },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum SpectrogramRange {
    /// Full spectrum from 0 Hz up to Nyquist (`sample_rate / 2`).
    Full,
    /// High-frequency inspection through `min(22.05 kHz, Nyquist)`, starting at
    /// 10 kHz when Nyquist exceeds 10 kHz and at half of Nyquist otherwise.
    Zoom,
}

impl From<SpectrogramRange> for at_core::SpectrogramRange {
    fn from(value: SpectrogramRange) -> Self {
        match value {
            SpectrogramRange::Full => Self::Full,
            SpectrogramRange::Zoom => Self::Zoom,
        }
    }
}

/// Flat row-major 2D STFT spectrogram ready for Android Compose Canvas rendering.
///
/// Pixel layout: `pixels[row * width + col]`, where `row = 0` is `max_freq_hz`
/// (top), `row = height - 1` is `min_freq_hz` (bottom), and `col = 0 .. width`
/// advances linearly across `0 .. duration_ms`.
#[derive(Debug, Clone, uniffi::Record)]
pub struct SpectrogramData {
    pub width: u32,
    pub height: u32,
    pub min_freq_hz: f32,
    pub max_freq_hz: f32,
    pub min_db: f32,
    pub max_db: f32,
    pub duration_ms: u64,
    pub layout: String,
    pub pixels: Vec<u8>,
}

impl From<at_core::SpectrogramData> for SpectrogramData {
    fn from(value: at_core::SpectrogramData) -> Self {
        Self {
            width: value.width,
            height: value.height,
            min_freq_hz: value.min_freq_hz,
            max_freq_hz: value.max_freq_hz,
            min_db: value.min_db,
            max_db: value.max_db,
            duration_ms: value.duration_ms,
            layout: value.layout,
            pixels: value.pixels,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct AcousticAuditResult {
    pub verdict: String,
    pub cutoff_hz: f32,
    pub roll_off_hz: f32,
    pub nyquist_hz: f32,
    pub high_band_energy_ratio: f64,
    pub sample_rate: u32,
    pub bit_depth: u32,
    pub bitrate_kbps: u32,
    pub codec: String,
    pub container: String,
    pub is_true_lossless: bool,
    pub confidence: f32,
    pub reason: String,
    pub summary: String,
}

impl From<at_core::AcousticAuditReport> for AcousticAuditResult {
    fn from(v: at_core::AcousticAuditReport) -> Self {
        Self {
            verdict: v.verdict,
            cutoff_hz: v.cutoff_hz,
            roll_off_hz: v.roll_off_hz,
            nyquist_hz: v.nyquist_hz,
            high_band_energy_ratio: v.high_band_energy_ratio,
            sample_rate: v.sample_rate,
            bit_depth: v.bit_depth,
            bitrate_kbps: v.bitrate_kbps,
            codec: v.codec,
            container: v.container,
            is_true_lossless: v.is_true_lossless,
            confidence: v.confidence,
            reason: v.reason,
            summary: v.summary,
        }
    }
}

impl From<AcousticAuditResult> for at_core::AcousticAuditReport {
    fn from(v: AcousticAuditResult) -> Self {
        Self {
            verdict: v.verdict,
            cutoff_hz: v.cutoff_hz,
            roll_off_hz: v.roll_off_hz,
            nyquist_hz: v.nyquist_hz,
            high_band_energy_ratio: v.high_band_energy_ratio,
            sample_rate: v.sample_rate,
            bit_depth: v.bit_depth,
            bitrate_kbps: v.bitrate_kbps,
            codec: v.codec,
            container: v.container,
            is_true_lossless: v.is_true_lossless,
            confidence: v.confidence,
            reason: v.reason,
            summary: v.summary,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct RichAudioMetadata {
    pub container: String,
    pub codec: String,
    pub sample_rate: u32,
    pub bit_depth: u32,
    pub channels: u32,
    pub average_bitrate_kbps: u32,
    pub duration_ms: u64,
    pub file_size_bytes: u64,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album_artist: Option<String>,
    pub album: Option<String>,
    pub genre: Option<String>,
    pub track_number: Option<u32>,
    pub disc_number: Option<u32>,
    pub year: Option<u32>,
    pub isrc: Option<String>,
    pub replaygain_track_gain: Option<String>,
    pub replaygain_track_peak: Option<String>,
    pub replaygain_album_gain: Option<String>,
    pub replaygain_album_peak: Option<String>,
    pub integrated_lufs: Option<f32>,
    pub true_peak_db: Option<f32>,
    pub has_cover_art: bool,
    pub cover_art_width: Option<u32>,
    pub cover_art_height: Option<u32>,
    pub cover_art_mime: Option<String>,
    pub has_synced_lyrics: bool,
    pub has_plain_lyrics: bool,
    pub synced_lyrics: Option<String>,
    pub plain_lyrics: Option<String>,
}

impl From<at_core::RichAudioMetadata> for RichAudioMetadata {
    fn from(v: at_core::RichAudioMetadata) -> Self {
        Self {
            container: v.container,
            codec: v.codec,
            sample_rate: v.sample_rate,
            bit_depth: v.bit_depth,
            channels: v.channels,
            average_bitrate_kbps: v.average_bitrate_kbps,
            duration_ms: v.duration_ms,
            file_size_bytes: v.file_size_bytes,
            title: v.title,
            artist: v.artist,
            album_artist: v.album_artist,
            album: v.album,
            genre: v.genre,
            track_number: v.track_number,
            disc_number: v.disc_number,
            year: v.year,
            isrc: v.isrc,
            replaygain_track_gain: v.replaygain_track_gain,
            replaygain_track_peak: v.replaygain_track_peak,
            replaygain_album_gain: v.replaygain_album_gain,
            replaygain_album_peak: v.replaygain_album_peak,
            integrated_lufs: v.integrated_lufs,
            true_peak_db: v.true_peak_db,
            has_cover_art: v.has_cover_art,
            cover_art_width: v.cover_art_width,
            cover_art_height: v.cover_art_height,
            cover_art_mime: v.cover_art_mime,
            has_synced_lyrics: v.has_synced_lyrics,
            has_plain_lyrics: v.has_plain_lyrics,
            synced_lyrics: v.synced_lyrics,
            plain_lyrics: v.plain_lyrics,
        }
    }
}

#[derive(Debug, Clone, Default, uniffi::Record)]
pub struct FlacMetadataWriteInput {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album_artist: Option<String>,
    pub album: Option<String>,
    pub genre: Option<String>,
    pub track_number: Option<u32>,
    pub disc_number: Option<u32>,
    pub year: Option<u32>,
    pub isrc: Option<String>,
    pub replaygain_track_gain: Option<String>,
    pub replaygain_track_peak: Option<String>,
    pub replaygain_album_gain: Option<String>,
    pub replaygain_album_peak: Option<String>,
    pub lufs: Option<String>,
    pub true_peak: Option<String>,
    pub synced_lyrics: Option<String>,
    pub plain_lyrics: Option<String>,
    pub cover_art_bytes: Option<Vec<u8>>,
    pub cover_art_mime: Option<String>,
    pub clear_cover_art: bool,
    pub preserve_existing_comments: bool,
}

impl From<FlacMetadataWriteInput> for at_core::FlacMetadataWriteSpec {
    fn from(v: FlacMetadataWriteInput) -> Self {
        Self {
            title: v.title,
            artist: v.artist,
            album_artist: v.album_artist,
            album: v.album,
            genre: v.genre,
            track_number: v.track_number,
            disc_number: v.disc_number,
            year: v.year,
            isrc: v.isrc,
            replaygain_track_gain: v.replaygain_track_gain,
            replaygain_track_peak: v.replaygain_track_peak,
            replaygain_album_gain: v.replaygain_album_gain,
            replaygain_album_peak: v.replaygain_album_peak,
            lufs: v.lufs,
            true_peak: v.true_peak,
            synced_lyrics: v.synced_lyrics,
            plain_lyrics: v.plain_lyrics,
            cover_art_bytes: v.cover_art_bytes,
            cover_art_mime: v.cover_art_mime,
            clear_cover_art: v.clear_cover_art,
            preserve_existing_comments: v.preserve_existing_comments,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FlacRemuxResult {
    pub input_container: String,
    pub was_already_flac: bool,
    pub sample_rate: u32,
    pub channels: u32,
    pub bits_per_sample: u32,
    pub total_samples: u64,
    pub frame_count: u64,
    pub duration_ms: u64,
    pub seekpoint_count: u32,
    pub md5_present: bool,
    pub output_size_bytes: u64,
}

impl From<at_core::FlacRemuxResult> for FlacRemuxResult {
    fn from(v: at_core::FlacRemuxResult) -> Self {
        Self {
            input_container: v.input_container,
            was_already_flac: v.was_already_flac,
            sample_rate: v.sample_rate,
            channels: v.channels,
            bits_per_sample: v.bits_per_sample,
            total_samples: v.total_samples,
            frame_count: v.frame_count,
            duration_ms: v.duration_ms,
            seekpoint_count: v.seekpoint_count,
            md5_present: v.md5_present,
            output_size_bytes: v.output_size_bytes,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FlacIntegrityResult {
    pub valid: bool,
    pub sample_rate: u32,
    pub channels: u32,
    pub bits_per_sample: u32,
    pub streaminfo_total_samples: u64,
    pub decoded_total_samples: u64,
    pub frame_count: u64,
    pub crc_mismatches: u32,
    pub has_seektable: bool,
    pub md5_present: bool,
    pub error_message: Option<String>,
}

impl From<at_core::FlacIntegrityResult> for FlacIntegrityResult {
    fn from(v: at_core::FlacIntegrityResult) -> Self {
        Self {
            valid: v.valid,
            sample_rate: v.sample_rate,
            channels: v.channels,
            bits_per_sample: v.bits_per_sample,
            streaminfo_total_samples: v.streaminfo_total_samples,
            decoded_total_samples: v.decoded_total_samples,
            frame_count: v.frame_count,
            crc_mismatches: v.crc_mismatches,
            has_seektable: v.has_seektable,
            md5_present: v.md5_present,
            error_message: v.error_message,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FileAuditResult {
    pub path: String,
    pub report: Option<AcousticAuditResult>,
    pub error: Option<String>,
}

impl From<at_core::FileAuditEntry> for FileAuditResult {
    fn from(v: at_core::FileAuditEntry) -> Self {
        Self {
            path: v.path,
            report: v.report.map(Into::into),
            error: v.error,
        }
    }
}

impl From<FileAuditResult> for at_core::FileAuditEntry {
    fn from(v: FileAuditResult) -> Self {
        Self {
            path: v.path,
            report: v.report.map(Into::into),
            error: v.error,
        }
    }
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct BatchAuditSummary {
    pub total_tracks: u32,
    pub authentic_lossless: u32,
    pub upsampled_or_transcoded: u32,
    pub lossy_or_downgraded: u32,
    pub inconclusive: u32,
    pub failed_count: u32,
    pub genuine_lossless_ratio: f64,
    pub min_cutoff_hz: Option<f32>,
    pub max_cutoff_hz: Option<f32>,
    pub median_cutoff_hz: Option<f32>,
}

impl From<at_core::BatchAuditSummary> for BatchAuditSummary {
    fn from(v: at_core::BatchAuditSummary) -> Self {
        Self {
            total_tracks: u32::try_from(v.total_tracks).unwrap_or(u32::MAX),
            authentic_lossless: u32::try_from(v.authentic_lossless).unwrap_or(u32::MAX),
            upsampled_or_transcoded: u32::try_from(v.upsampled_or_transcoded).unwrap_or(u32::MAX),
            lossy_or_downgraded: u32::try_from(v.lossy_or_downgraded).unwrap_or(u32::MAX),
            inconclusive: u32::try_from(v.inconclusive).unwrap_or(u32::MAX),
            failed_count: u32::try_from(v.failed_count).unwrap_or(u32::MAX),
            genuine_lossless_ratio: v.genuine_lossless_ratio,
            min_cutoff_hz: v.min_cutoff_hz,
            max_cutoff_hz: v.max_cutoff_hz,
            median_cutoff_hz: v.median_cutoff_hz,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct BoundedBatchAuditResult {
    pub entries: Vec<FileAuditResult>,
    pub summary: BatchAuditSummary,
    pub requested_files: u32,
    pub processed_files: u32,
    pub truncated_files: u32,
    pub applied_max_files: u32,
}

impl From<at_core::BoundedBatchAuditReport> for BoundedBatchAuditResult {
    fn from(v: at_core::BoundedBatchAuditReport) -> Self {
        Self {
            entries: v.entries.into_iter().map(Into::into).collect(),
            summary: v.summary.into(),
            requested_files: u32::try_from(v.requested_files).unwrap_or(u32::MAX),
            processed_files: u32::try_from(v.processed_files).unwrap_or(u32::MAX),
            truncated_files: u32::try_from(v.truncated_files).unwrap_or(u32::MAX),
            applied_max_files: u32::try_from(v.applied_max_files).unwrap_or(u32::MAX),
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct BatchAuditResult {
    pub results: Vec<FileAuditResult>,
    pub genuine_hires: u32,
    pub genuine_cd: u32,
    pub upscaled_lossy: u32,
    pub transcoded: u32,
    pub high_quality_lossy: u32,
    pub errors: u32,
}

/// Blocking batch audit. Run on a background thread for large libraries.
#[uniffi::export]
pub fn audit_files_batch(paths: Vec<String>, max_parallel: u32) -> BatchAuditResult {
    let batch = at_core::audit_files_batch(&paths, max_parallel as usize);
    let results = paths
        .into_iter()
        .zip(batch.results)
        .map(|(path, result)| {
            let (report, error) = match result {
                Ok(report) => (Some(report.into()), None),
                Err(error) => (None, Some(error)),
            };
            FileAuditResult {
                path,
                report,
                error,
            }
        })
        .collect();
    BatchAuditResult {
        results,
        genuine_hires: batch.genuine_hires as u32,
        genuine_cd: batch.genuine_cd as u32,
        upscaled_lossy: batch.upscaled_lossy as u32,
        transcoded: batch.transcoded as u32,
        high_quality_lossy: batch.high_quality_lossy as u32,
        errors: batch.errors as u32,
    }
}

/// Bounded blocking batch audit enforcing `max_files` and isolating per-file errors.
#[uniffi::export]
pub fn audit_files_batch_bounded(paths: Vec<String>, max_files: u32) -> BoundedBatchAuditResult {
    at_core::audit_files_batch_bounded(&paths, max_files as usize).into()
}

/// Aggregate per-file batch audit outcomes into deterministic summary statistics.
#[uniffi::export]
pub fn summarize_audit_results(results: Vec<FileAuditResult>) -> BatchAuditSummary {
    let entries: Vec<at_core::FileAuditEntry> = results.into_iter().map(Into::into).collect();
    at_core::summarize_file_audit_entries(&entries).into()
}

/// Aggregate successful acoustic audit reports into deterministic summary statistics.
#[uniffi::export]
pub fn summarize_audit_reports(reports: Vec<AcousticAuditResult>) -> BatchAuditSummary {
    let core_reports: Vec<at_core::AcousticAuditReport> =
        reports.into_iter().map(Into::into).collect();
    at_core::summarize_audit_reports(&core_reports).into()
}

#[uniffi::export]
pub fn audit_audio_file(path: String) -> Result<AcousticAuditResult, AtCoreError> {
    let report = at_core::audit_audio_file(Path::new(&path))?;
    Ok(report.into())
}

/// Generate a spectrogram with up to 8192 pixels per axis and 16 MiB of pixels.
#[uniffi::export]
pub fn generate_spectrogram(
    path: String,
    width: u32,
    height: u32,
    range: SpectrogramRange,
) -> Result<SpectrogramData, AtCoreError> {
    let spec = at_core::build_spectrogram_from_file(Path::new(&path), width, height, range.into())?;
    Ok(spec.into())
}

/// Generate a spectrogram from nonempty mono PCM with a positive sample rate.
#[uniffi::export]
pub fn generate_spectrogram_from_pcm(
    samples: Vec<f32>,
    sample_rate: u32,
    width: u32,
    height: u32,
    range: SpectrogramRange,
) -> Result<SpectrogramData, AtCoreError> {
    let spec = at_core::build_spectrogram_from_samples(
        &samples,
        sample_rate,
        width,
        height,
        range.into(),
    )?;
    Ok(spec.into())
}

#[uniffi::export]
pub fn read_audio_metadata(path: String) -> Result<RichAudioMetadata, AtCoreError> {
    let meta = at_core::read_audio_metadata_file(Path::new(&path))?;
    Ok(meta.into())
}

#[uniffi::export]
pub fn write_flac_metadata(
    path: String,
    metadata: FlacMetadataWriteInput,
) -> Result<RichAudioMetadata, AtCoreError> {
    let spec: at_core::FlacMetadataWriteSpec = metadata.into();
    let updated = at_core::write_flac_metadata_file(Path::new(&path), &spec)?;
    Ok(updated.into())
}

#[uniffi::export]
pub fn remux_fmp4_to_flac(
    input_path: String,
    output_path: String,
) -> Result<FlacRemuxResult, AtCoreError> {
    let res = at_core::remux_fmp4_to_flac(Path::new(&input_path), Path::new(&output_path))?;
    Ok(res.into())
}

#[uniffi::export]
pub fn verify_flac_integrity(path: String) -> Result<FlacIntegrityResult, AtCoreError> {
    let res = at_core::verify_flac_integrity(Path::new(&path))?;
    Ok(res.into())
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CoverArtData {
    pub bytes: Vec<u8>,
    pub mime: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

impl From<at_core::CoverArtData> for CoverArtData {
    fn from(v: at_core::CoverArtData) -> Self {
        Self {
            bytes: v.bytes,
            mime: v.mime,
            width: v.width,
            height: v.height,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CoverPalette {
    pub primary_rgb: Vec<u8>,
    pub secondary_rgb: Vec<u8>,
    pub accent_rgb: Vec<u8>,
    pub on_accent_rgb: Vec<u8>,
    pub gradient_top_rgb: Vec<u8>,
    pub gradient_bottom_rgb: Vec<u8>,
    pub is_dark: bool,
    pub source_pixels: u32,
}

impl From<at_core::CoverPalette> for CoverPalette {
    fn from(v: at_core::CoverPalette) -> Self {
        Self {
            primary_rgb: v.primary_rgb.to_vec(),
            secondary_rgb: v.secondary_rgb.to_vec(),
            accent_rgb: v.accent_rgb.to_vec(),
            on_accent_rgb: v.on_accent_rgb.to_vec(),
            gradient_top_rgb: v.gradient_top_rgb.to_vec(),
            gradient_bottom_rgb: v.gradient_bottom_rgb.to_vec(),
            is_dark: v.is_dark,
            source_pixels: v.source_pixels,
        }
    }
}

#[uniffi::export]
pub fn read_audio_cover_art(path: String) -> Result<Option<CoverArtData>, AtCoreError> {
    let cover = at_core::read_artwork_file(Path::new(&path))?;
    Ok(cover.map(Into::into))
}

#[uniffi::export]
pub fn extract_cover_art_bytes(data: Vec<u8>) -> Option<CoverArtData> {
    at_core::extract_cover_art(&data).map(Into::into)
}

#[uniffi::export]
pub fn extract_cover_palette(rgba: Vec<u8>, width: u32, height: u32) -> Option<CoverPalette> {
    at_core::extract_cover_palette_rgba(&rgba, width, height).map(Into::into)
}

#[uniffi::export]
pub fn parse_lyrics_json(raw_lyrics: String) -> Result<String, AtCoreError> {
    let entries = at_core::parse_lyrics(&raw_lyrics);
    serde_json::to_string(&entries).map_err(|e| AtCoreError::InvalidInput { msg: e.to_string() })
}

#[uniffi::export]
pub fn find_current_line_index(
    line_times: Vec<i64>,
    line_durations: Vec<i64>,
    position_ms: i64,
    lead_ms: i64,
) -> i32 {
    at_core::find_current_line_index(&line_times, &line_durations, position_ms, lead_ms)
}

#[uniffi::export]
pub fn lyrics_focus_state_json(
    raw_lyrics: String,
    position_ms: i64,
    lead_ms: i64,
) -> Result<String, AtCoreError> {
    let entries = at_core::parse_lyrics(&raw_lyrics);
    let state = at_core::focus_state_at(&entries, position_ms, lead_ms);
    serde_json::to_string(&state).map_err(|e| AtCoreError::InvalidInput { msg: e.to_string() })
}

#[uniffi::export]
pub fn lyrics_focus_state_from_entries_json(
    entries_json: String,
    position_ms: i64,
    lead_ms: i64,
) -> Result<String, AtCoreError> {
    let entries: Vec<at_core::ParsedLyricsEntry> = serde_json::from_str(&entries_json)
        .map_err(|e| AtCoreError::InvalidInput { msg: e.to_string() })?;
    let state = at_core::focus_state_at(&entries, position_ms, lead_ms);
    serde_json::to_string(&state).map_err(|e| AtCoreError::InvalidInput { msg: e.to_string() })
}

#[derive(Debug, Clone, Copy, uniffi::Record)]
pub struct LyricIntervalMs {
    pub start_ms: u32,
    pub end_ms: u32,
}

#[derive(Debug, Clone, Copy, uniffi::Record)]
pub struct LyricsAlignResult {
    pub tempo_ratio: f64,
    pub offset_ms: i32,
    pub confidence: f64,
}

#[uniffi::export]
pub fn align_lyrics_to_audio(
    samples: Vec<f32>,
    sample_rate: u32,
    intervals: Vec<LyricIntervalMs>,
    track_duration_ms: u32,
    initial_tempo_ratio: Option<f64>,
) -> LyricsAlignResult {
    let intervals: Vec<_> = intervals
        .into_iter()
        .map(|interval| at_core::LyricIntervalMs {
            start_ms: interval.start_ms,
            end_ms: interval.end_ms,
        })
        .collect();
    let result = at_core::align_lyrics_to_audio(
        &samples,
        sample_rate,
        &intervals,
        track_duration_ms,
        initial_tempo_ratio,
    );
    LyricsAlignResult {
        tempo_ratio: result.tempo_ratio,
        offset_ms: result.offset_ms,
        confidence: result.confidence,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spectrogram_entry_points_return_typed_errors_for_invalid_input() {
        assert!(matches!(
            generate_spectrogram(String::new(), u32::MAX, u32::MAX, SpectrogramRange::Full),
            Err(AtCoreError::InvalidInput { .. })
        ));
        for (samples, rate) in [
            (Vec::new(), 44_100),
            (vec![0.0], 0),
            (vec![f32::NAN], 44_100),
        ] {
            assert!(matches!(
                generate_spectrogram_from_pcm(samples, rate, 3, 5, SpectrogramRange::Zoom),
                Err(AtCoreError::InvalidInput { .. })
            ));
        }
    }

    #[test]
    fn pcm_spectrogram_keeps_row_major_shape_and_zoom_range_at_ffi_boundary() {
        let spec =
            generate_spectrogram_from_pcm(vec![0.0; 441], 44_100, 3, 5, SpectrogramRange::Zoom)
                .unwrap();
        assert_eq!((spec.width, spec.height), (3, 5));
        assert_eq!((spec.min_freq_hz, spec.max_freq_hz), (10_000.0, 22_050.0));
        assert_eq!(spec.layout, "row-major-top-to-bottom-high-to-low");
        assert_eq!(spec.pixels, vec![0; 15]);
    }
}
