// ArchiveTune (2026)
// © Rukamori — github.com/rukamori
// GPL-3.0 License | Contributors: see git history
// Do not remove or alter this notice. - Per GPL-3.0 Section 4 & Section 5

#![forbid(unsafe_code)]

//! Pure-Rust core audio DSP, lyrics parsing, tagging, cache crypto, and automix engine.
//! Decoupled from JNI/platform bindings for shared use across Desktop, Android, and RPi.

pub mod audio_codec_pcm;
pub mod audio_dsp_eq;
pub mod audio_tags;
pub mod cache_crypto;
pub mod cover_palette;
pub mod cue_pls_parser;
pub mod dsp_filters;
pub mod embedded_lyrics;
pub mod flac_remux;
pub mod http_range_sync;
pub mod lyrics_align;
pub mod lyrics_export_lrc;
pub mod lyrics_parser;
pub mod offline_plan;
pub mod planner;
pub mod playback_dynamics;
pub mod playlist_dedup;
pub mod qrc_parser;
pub mod romanization;
pub mod spectrum;
pub mod stream_selector;
pub mod tempo;
pub mod track_matching;
pub mod ttml_parser;
pub mod unified_history;
pub mod waveform_peaks;

pub use audio_tags::{
    CoverArtData, FlacMetadataWriteSpec, MAX_AUDIO_FILE_BYTES, MetadataError, RichAudioMetadata,
    extract_artwork_bytes, extract_cover_art, read_artwork_file, read_audio_metadata_bytes,
    read_audio_metadata_file, write_flac_metadata_bytes, write_flac_metadata_file,
};
pub use cover_palette::{
    CoverPalette, ON_DARK_RGB, SURFACE_DARK_RGB, extract_cover_palette_rgba, wcag_contrast_ratio,
};
pub use embedded_lyrics::{
    EmbeddedLyricsBreakdown, extract_embedded_lyrics, extract_embedded_lyrics_breakdown,
};
pub use flac_remux::{
    DecodedPcmMono, FlacIntegrityResult, FlacRemuxResult, RemuxError, decode_audio_bytes_to_mono,
    remux_fmp4_to_flac, remux_fmp4_to_flac_bytes, verify_flac_integrity,
    verify_flac_integrity_bytes,
};
pub use lyrics_align::{LyricIntervalMs, LyricsAlignResult, align_lyrics_to_audio};
pub use lyrics_parser::{
    LyricsFocusState, ParsedLyricsEntry, ParsedWordTimestamp, find_current_line_index,
    focus_state_at, parse_lyrics, parse_qrc, serialize_entries_to_json,
};
pub use planner::{
    AutoMixAnalysisRaw, AutoMixPlanRaw, AutoMixPreferredStyle, AutoMixStyleRaw, plan_automix,
    plan_automix_with_style,
};
pub use playback_dynamics::{WsolaScratch, time_stretch_wsola_mono, time_stretch_wsola_mono_into};
pub use spectrum::{
    AcousticAuditReport, AuditError, BatchAuditReport, BatchAuditSummary, BoundedBatchAuditReport,
    DEFAULT_MAX_BATCH_AUDIT_FILES, FileAuditEntry, MAX_BATCH_AUDIT_FILES, SpectrogramData,
    SpectrogramRange, Spectrum, SpectrumError, VERDICT_HIGH_QUALITY_LOSSY,
    VERDICT_SUSPECTED_TRANSCODE, VERDICT_TRUE_LOSSLESS, VERDICT_UPSCALED_LOSSY,
    analyze_acoustic_samples, audit_audio_bytes, audit_audio_file, audit_files_batch,
    audit_files_batch_bounded, build_spectrogram_from_bytes, build_spectrogram_from_file,
    build_spectrogram_from_samples, summarize_audit_reports, summarize_audit_results,
    summarize_file_audit_entries,
};
pub use tempo::{TempoEstimate, estimate_tempo};
pub use track_matching::{
    DURATION_TOLERANCE_MS, MIN_MATCH_SCORE, best_match_index, duration_matches,
    has_version_mismatch, normalize, normalize_title, score, search_artist, search_title,
    significant_tokens, token_overlap,
};
pub use unified_history::{
    DeviceKind, HistoryPlayEvent, HistorySource, LOCAL_REMOTE_DEDUP_WINDOW_MS,
    REMOTE_DEDUP_WINDOW_MS, RemoteHistoryItem, TopArtistStat, TopTrackStat, UnifiedStats,
    aggregate_unified_stats, canonical_track_key, merge_remote_history, normalize_history_artist,
    normalize_history_title,
};
