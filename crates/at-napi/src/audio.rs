// ArchiveTune (2026)
// © Rukamori — github.com/rukamori
// GPL-3.0 License | Contributors: see git history

use napi::bindgen_prelude::*;
use napi_derive::napi;
use std::path::Path;

#[napi(string_enum)]
#[derive(Debug, PartialEq, Eq)]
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

/// Flat row-major 2D STFT spectrogram ready for Node and Electron consumers.
///
/// Pixel layout: `pixels[row * width + col]`, where `row = 0` is `max_freq_hz`
/// (top), `row = height - 1` is `min_freq_hz` (bottom), and `col = 0 .. width`
/// advances linearly across `0 .. duration_ms`.
#[napi(object, object_from_js = false)]
pub struct SpectrogramData {
    pub width: u32,
    pub height: u32,
    pub min_freq_hz: f32,
    pub max_freq_hz: f32,
    pub min_db: f32,
    pub max_db: f32,
    pub duration_ms: BigInt,
    pub layout: String,
    pub pixels: Buffer,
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
            duration_ms: value.duration_ms.into(),
            layout: value.layout,
            pixels: value.pixels.into(),
        }
    }
}

#[napi(object)]
#[derive(Clone)]
pub struct AcousticAuditResult {
    pub verdict: String,
    pub cutoff_hz: f64,
    pub roll_off_hz: f64,
    pub nyquist_hz: f64,
    pub high_band_energy_ratio: f64,
    pub sample_rate: u32,
    pub bit_depth: u32,
    pub bitrate_kbps: u32,
    pub codec: String,
    pub container: String,
    pub is_true_lossless: bool,
    pub confidence: f64,
    pub reason: String,
    pub summary: String,
}

impl From<at_core::AcousticAuditReport> for AcousticAuditResult {
    fn from(v: at_core::AcousticAuditReport) -> Self {
        Self {
            verdict: v.verdict,
            cutoff_hz: v.cutoff_hz as f64,
            roll_off_hz: v.roll_off_hz as f64,
            nyquist_hz: v.nyquist_hz as f64,
            high_band_energy_ratio: v.high_band_energy_ratio,
            sample_rate: v.sample_rate,
            bit_depth: v.bit_depth,
            bitrate_kbps: v.bitrate_kbps,
            codec: v.codec,
            container: v.container,
            is_true_lossless: v.is_true_lossless,
            confidence: v.confidence as f64,
            reason: v.reason,
            summary: v.summary,
        }
    }
}

impl From<AcousticAuditResult> for at_core::AcousticAuditReport {
    fn from(v: AcousticAuditResult) -> Self {
        Self {
            verdict: v.verdict,
            cutoff_hz: v.cutoff_hz as f32,
            roll_off_hz: v.roll_off_hz as f32,
            nyquist_hz: v.nyquist_hz as f32,
            high_band_energy_ratio: v.high_band_energy_ratio,
            sample_rate: v.sample_rate,
            bit_depth: v.bit_depth,
            bitrate_kbps: v.bitrate_kbps,
            codec: v.codec,
            container: v.container,
            is_true_lossless: v.is_true_lossless,
            confidence: v.confidence as f32,
            reason: v.reason,
            summary: v.summary,
        }
    }
}

#[napi(object, object_from_js = false)]
pub struct RichAudioMetadata {
    pub container: String,
    pub codec: String,
    pub sample_rate: u32,
    pub bit_depth: u32,
    pub channels: u32,
    pub average_bitrate_kbps: u32,
    pub duration_ms: BigInt,
    pub file_size_bytes: BigInt,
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
            duration_ms: v.duration_ms.into(),
            file_size_bytes: v.file_size_bytes.into(),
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

#[napi(object, object_to_js = false)]
#[derive(Default)]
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
    pub cover_art_bytes: Option<Buffer>,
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
            cover_art_bytes: v.cover_art_bytes.map(Vec::from),
            cover_art_mime: v.cover_art_mime,
            clear_cover_art: v.clear_cover_art,
            preserve_existing_comments: v.preserve_existing_comments,
        }
    }
}

#[napi(object, object_from_js = false)]
pub struct FlacRemuxResult {
    pub input_container: String,
    pub was_already_flac: bool,
    pub sample_rate: u32,
    pub channels: u32,
    pub bits_per_sample: u32,
    pub total_samples: BigInt,
    pub frame_count: BigInt,
    pub duration_ms: BigInt,
    pub seekpoint_count: u32,
    pub md5_present: bool,
    pub output_size_bytes: BigInt,
}

impl From<at_core::FlacRemuxResult> for FlacRemuxResult {
    fn from(v: at_core::FlacRemuxResult) -> Self {
        Self {
            input_container: v.input_container,
            was_already_flac: v.was_already_flac,
            sample_rate: v.sample_rate,
            channels: v.channels,
            bits_per_sample: v.bits_per_sample,
            total_samples: v.total_samples.into(),
            frame_count: v.frame_count.into(),
            duration_ms: v.duration_ms.into(),
            seekpoint_count: v.seekpoint_count,
            md5_present: v.md5_present,
            output_size_bytes: v.output_size_bytes.into(),
        }
    }
}

#[napi(object, object_from_js = false)]
pub struct FlacIntegrityResult {
    pub valid: bool,
    pub sample_rate: u32,
    pub channels: u32,
    pub bits_per_sample: u32,
    pub streaminfo_total_samples: BigInt,
    pub decoded_total_samples: BigInt,
    pub frame_count: BigInt,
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
            streaminfo_total_samples: v.streaminfo_total_samples.into(),
            decoded_total_samples: v.decoded_total_samples.into(),
            frame_count: v.frame_count.into(),
            crc_mismatches: v.crc_mismatches,
            has_seektable: v.has_seektable,
            md5_present: v.md5_present,
            error_message: v.error_message,
        }
    }
}

#[napi(object)]
#[derive(Clone)]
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

#[napi(object, object_from_js = false)]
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

#[napi(object, object_from_js = false)]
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

#[napi(object, object_from_js = false)]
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
#[napi]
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
#[napi]
pub fn audit_files_batch_bounded(paths: Vec<String>, max_files: u32) -> BoundedBatchAuditResult {
    at_core::audit_files_batch_bounded(&paths, max_files as usize).into()
}

/// Aggregate per-file batch audit outcomes into deterministic summary statistics.
#[napi]
pub fn summarize_audit_results(results: Vec<FileAuditResult>) -> BatchAuditSummary {
    let entries: Vec<at_core::FileAuditEntry> = results.into_iter().map(Into::into).collect();
    at_core::summarize_file_audit_entries(&entries).into()
}

/// Aggregate successful acoustic audit reports into deterministic summary statistics.
#[napi]
pub fn summarize_audit_reports(reports: Vec<AcousticAuditResult>) -> BatchAuditSummary {
    let core_reports: Vec<at_core::AcousticAuditReport> =
        reports.into_iter().map(Into::into).collect();
    at_core::summarize_audit_reports(&core_reports).into()
}

#[napi]
pub fn audit_audio_file(path: String) -> Result<AcousticAuditResult> {
    let report = at_core::audit_audio_file(Path::new(&path)).map_err(audit_error)?;
    Ok(report.into())
}

/// Generate a spectrogram with up to 8192 pixels per axis and 16 MiB of pixels.
#[napi]
pub fn generate_spectrogram(
    path: String,
    width: u32,
    height: u32,
    range: SpectrogramRange,
) -> Result<SpectrogramData> {
    let spec = at_core::build_spectrogram_from_file(Path::new(&path), width, height, range.into())
        .map_err(audit_error)?;
    Ok(spec.into())
}

/// Generate a spectrogram from nonempty mono PCM with a positive sample rate.
#[napi]
pub fn generate_spectrogram_from_pcm(
    samples: Float32Array,
    sample_rate: u32,
    width: u32,
    height: u32,
    range: SpectrogramRange,
) -> Result<SpectrogramData> {
    let spec = at_core::build_spectrogram_from_samples(
        samples.as_ref(),
        sample_rate,
        width,
        height,
        range.into(),
    )
    .map_err(audit_error)?;
    Ok(spec.into())
}

#[napi]
pub fn read_audio_metadata(path: String) -> Result<RichAudioMetadata> {
    let meta = at_core::read_audio_metadata_file(Path::new(&path)).map_err(metadata_error)?;
    Ok(meta.into())
}

#[napi]
pub fn write_flac_metadata(
    path: String,
    metadata: FlacMetadataWriteInput,
) -> Result<RichAudioMetadata> {
    if metadata
        .cover_art_bytes
        .as_ref()
        .is_some_and(|cover| cover.len() > at_core::audio_tags::MAX_FLAC_METADATA_BLOCK)
    {
        return Err(metadata_error(at_core::MetadataError::InvalidFlac(
            "cover art exceeds the FLAC metadata block size".into(),
        )));
    }
    let spec: at_core::FlacMetadataWriteSpec = metadata.into();
    let updated =
        at_core::write_flac_metadata_file(Path::new(&path), &spec).map_err(metadata_error)?;
    Ok(updated.into())
}

#[napi]
pub fn remux_fmp4_to_flac(input_path: String, output_path: String) -> Result<FlacRemuxResult> {
    let res = at_core::remux_fmp4_to_flac(Path::new(&input_path), Path::new(&output_path))
        .map_err(remux_error)?;
    Ok(res.into())
}

#[napi]
pub fn verify_flac_integrity(path: String) -> Result<FlacIntegrityResult> {
    let res = at_core::verify_flac_integrity(Path::new(&path)).map_err(remux_error)?;
    Ok(res.into())
}

#[napi(object, object_from_js = false)]
pub struct CoverArtResult {
    pub bytes: Buffer,
    pub mime: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

impl From<at_core::CoverArtData> for CoverArtResult {
    fn from(v: at_core::CoverArtData) -> Self {
        Self {
            bytes: v.bytes.into(),
            mime: v.mime,
            width: v.width,
            height: v.height,
        }
    }
}

#[napi(object, object_from_js = false)]
pub struct CoverPaletteResult {
    pub primary_rgb: Vec<u32>,
    pub secondary_rgb: Vec<u32>,
    pub accent_rgb: Vec<u32>,
    pub on_accent_rgb: Vec<u32>,
    pub gradient_top_rgb: Vec<u32>,
    pub gradient_bottom_rgb: Vec<u32>,
    pub is_dark: bool,
    pub source_pixels: u32,
}

impl From<at_core::CoverPalette> for CoverPaletteResult {
    fn from(v: at_core::CoverPalette) -> Self {
        let rgb = |c: [u8; 3]| vec![u32::from(c[0]), u32::from(c[1]), u32::from(c[2])];
        Self {
            primary_rgb: rgb(v.primary_rgb),
            secondary_rgb: rgb(v.secondary_rgb),
            accent_rgb: rgb(v.accent_rgb),
            on_accent_rgb: rgb(v.on_accent_rgb),
            gradient_top_rgb: rgb(v.gradient_top_rgb),
            gradient_bottom_rgb: rgb(v.gradient_bottom_rgb),
            is_dark: v.is_dark,
            source_pixels: v.source_pixels,
        }
    }
}

#[napi]
pub fn read_audio_cover_art(path: String) -> Result<Option<CoverArtResult>> {
    let cover = at_core::read_artwork_file(Path::new(&path)).map_err(metadata_error)?;
    Ok(cover.map(Into::into))
}

#[napi]
pub fn extract_cover_art_bytes(data: Buffer) -> Option<CoverArtResult> {
    at_core::extract_cover_art(data.as_ref()).map(Into::into)
}

#[napi]
pub fn extract_cover_palette(rgba: Buffer, width: u32, height: u32) -> Option<CoverPaletteResult> {
    at_core::extract_cover_palette_rgba(rgba.as_ref(), width, height).map(Into::into)
}

#[napi]
pub fn parse_lyrics_json(raw_lyrics: String) -> Result<String> {
    let entries = at_core::parse_lyrics(&raw_lyrics);
    serde_json::to_string(&entries).map_err(|e| Error::from_reason(e.to_string()))
}

#[napi]
pub fn find_current_line_index(
    line_times: Vec<i64>,
    line_durations: Vec<i64>,
    position_ms: i64,
    lead_ms: i64,
) -> i32 {
    at_core::find_current_line_index(&line_times, &line_durations, position_ms, lead_ms)
}

#[napi]
pub fn lyrics_focus_state_json(
    raw_lyrics: String,
    position_ms: i64,
    lead_ms: i64,
) -> Result<String> {
    let entries = at_core::parse_lyrics(&raw_lyrics);
    let state = at_core::focus_state_at(&entries, position_ms, lead_ms);
    serde_json::to_string(&state).map_err(|e| Error::from_reason(e.to_string()))
}

#[napi]
pub fn lyrics_focus_state_from_entries_json(
    entries_json: String,
    position_ms: i64,
    lead_ms: i64,
) -> Result<String> {
    let entries: Vec<at_core::ParsedLyricsEntry> = serde_json::from_str(&entries_json)
        .map_err(|e| Error::new(Status::InvalidArg, e.to_string()))?;
    let state = at_core::focus_state_at(&entries, position_ms, lead_ms);
    serde_json::to_string(&state).map_err(|e| Error::from_reason(e.to_string()))
}

fn audit_error(err: at_core::AuditError) -> Error {
    match err {
        at_core::AuditError::InvalidInput(_) => Error::new(Status::InvalidArg, err.to_string()),
        _ => Error::from_reason(err.to_string()),
    }
}

fn metadata_error(err: at_core::MetadataError) -> Error {
    Error::from_reason(err.to_string())
}

fn remux_error(err: at_core::RemuxError) -> Error {
    match err {
        at_core::RemuxError::InvalidInput(_) => Error::new(Status::InvalidArg, err.to_string()),
        _ => Error::from_reason(err.to_string()),
    }
}
