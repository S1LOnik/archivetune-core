// ArchiveTune (2026)
// © Rukamori — github.com/rukamori
// GPL-3.0 License | Contributors: see git history
// Do not remove or alter this notice. - Per GPL-3.0 Section 4 & Section 5

use std::f32::consts::TAU;
use std::fmt;
use std::fs;
use std::path::Path;
use std::sync::Arc;

use realfft::num_complex::Complex32;
use realfft::{RealFftPlanner, RealToComplex};
use serde::{Deserialize, Serialize};

/// An AutoMix FFT plan and reusable buffers for one stream of real PCM frames.
pub struct Spectrum {
    plan: Arc<dyn RealToComplex<f32>>,
    pub input: Vec<f32>,
    bins: Vec<Complex32>,
    scratch: Vec<Complex32>,
    pub magnitudes: Vec<f32>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum SpectrumError {
    UnsupportedSize,
    BufferLength,
    TransformFailed,
}

impl fmt::Display for SpectrumError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::UnsupportedSize => "AutoMix FFT size must be 512 or 1024",
            Self::BufferLength => "AutoMix FFT input or output has the wrong length",
            Self::TransformFailed => "AutoMix FFT failed",
        })
    }
}

impl std::error::Error for SpectrumError {}

impl Spectrum {
    pub fn new(size: usize) -> Result<Self, SpectrumError> {
        if !matches!(size, 512 | 1024) {
            return Err(SpectrumError::UnsupportedSize);
        }

        let plan = RealFftPlanner::new().plan_fft_forward(size);
        Ok(Self {
            input: plan.make_input_vec(),
            bins: plan.make_output_vec(),
            scratch: plan.make_scratch_vec(),
            magnitudes: vec![0.0; size / 2],
            plan,
        })
    }

    /// Writes unnormalized magnitudes for bins `0..size / 2`, excluding Nyquist.
    pub fn magnitude_spectrum(
        &mut self,
        input: &[f32],
        magnitudes: &mut [f32],
    ) -> Result<(), SpectrumError> {
        if input.len() != self.input.len() || magnitudes.len() != self.magnitudes.len() {
            return Err(SpectrumError::BufferLength);
        }

        self.input.copy_from_slice(input);
        self.transform()?;
        magnitudes.copy_from_slice(&self.magnitudes);
        Ok(())
    }

    pub fn transform(&mut self) -> Result<(), SpectrumError> {
        if self.input.iter().any(|v| !v.is_finite()) {
            return Err(SpectrumError::TransformFailed);
        }
        self.plan
            .process_with_scratch(&mut self.input, &mut self.bins, &mut self.scratch)
            .map_err(|_| SpectrumError::TransformFailed)?;
        for (magnitude, bin) in self.magnitudes.iter_mut().zip(&self.bins) {
            *magnitude = bin.re.hypot(bin.im);
            if !magnitude.is_finite() {
                return Err(SpectrumError::TransformFailed);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    fn reference_bin(input: &[f32], bin: usize) -> f64 {
        let mut real = 0.0;
        let mut imaginary = 0.0;
        for (sample_index, &sample) in input.iter().enumerate() {
            let angle = TAU * (sample_index * bin) as f64 / input.len() as f64;
            real += sample as f64 * angle.cos();
            imaginary -= sample as f64 * angle.sin();
        }
        real.hypot(imaginary)
    }

    #[test]
    fn consecutive_frames_match_reference_dft() {
        for size in [512, 1024] {
            let mut fft = Spectrum::new(size).unwrap();
            let mut magnitudes = vec![f32::NAN; size / 2];
            let mut noise_state = 12345u32;
            let frames = [
                vec![0.0; size],
                (0..size).map(|i| if i == 7 { 1.0 } else { 0.0 }).collect(),
                vec![1.0; size],
                (0..size)
                    .map(|i| if i % 2 == 0 { 1.0 } else { -1.0 })
                    .collect(),
                (0..size)
                    .map(|i| (TAU * (i * 19) as f64 / size as f64).sin() as f32)
                    .collect(),
                (0..size)
                    .map(|_| {
                        noise_state = noise_state.wrapping_mul(1664525).wrapping_add(1013904223);
                        f32::from((noise_state >> 16) as i16) / 32768.0
                    })
                    .collect(),
            ];

            for frame in frames {
                fft.magnitude_spectrum(&frame, &mut magnitudes).unwrap();
                for (bin, &actual) in magnitudes.iter().enumerate() {
                    let expected = reference_bin(&frame, bin);
                    assert!(
                        (f64::from(actual) - expected).abs() < 0.0002,
                        "size {size}, bin {bin}: expected {expected}, got {actual}"
                    );
                }
            }
        }
    }

    #[test]
    fn wrong_buffer_lengths_leave_the_output_unchanged() {
        let mut fft = Spectrum::new(512).unwrap();
        let mut output = [3.0; 256];
        assert_eq!(
            fft.magnitude_spectrum(&[], &mut output),
            Err(SpectrumError::BufferLength)
        );
        assert_eq!(
            fft.magnitude_spectrum(&[0.0; 512], &mut output[..255]),
            Err(SpectrumError::BufferLength)
        );
        assert_eq!(output, [3.0; 256]);

        fft.magnitude_spectrum(&[0.0; 512], &mut output).unwrap();
        assert_eq!(output, [0.0; 256]);
    }

    #[test]
    fn rejects_unsupported_sizes() {
        for size in [0, 1, 511, 2048, usize::MAX] {
            assert!(matches!(
                Spectrum::new(size),
                Err(SpectrumError::UnsupportedSize)
            ));
        }
    }
}

/// Canonical acoustic audit verdicts aligned with `acousticAudit.ts`.
pub const VERDICT_TRUE_LOSSLESS: &str = "TRUE_LOSSLESS";
pub const VERDICT_UPSCALED_LOSSY: &str = "UPSCALED_LOSSY";
pub const VERDICT_SUSPECTED_TRANSCODE: &str = "SUSPECTED_TRANSCODE";
pub const VERDICT_HIGH_QUALITY_LOSSY: &str = "HIGH_QUALITY_LOSSY";

const AUDIT_FFT_SIZE: usize = 4096;
const AUDIT_HOP_SIZE: usize = 2048;
const MAX_AUDIT_WINDOWS: usize = 48;
const MAX_SPECTROGRAM_AXIS: u32 = 8192;
const MAX_SPECTROGRAM_PIXELS: u64 = 16 * 1024 * 1024;
const AUDIT_NOISE_FLOOR_DB: f32 = -96.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SpectrogramRange {
    /// Full audible-to-Nyquist frequency span (`0 Hz .. sample_rate / 2`).
    Full,
    /// High-frequency inspection span (`10_000 Hz .. min(22_050 Hz, nyquist_hz)`).
    Zoom,
}

/// Flat 2D STFT spectrogram ready for canvas / Compose bitmap rendering.
///
/// Memory layout is strictly row-major: `pixels[row * width + col]` where
/// `row = 0` corresponds to `max_freq_hz` (top of image), `row = height - 1`
/// corresponds to `min_freq_hz` (bottom of image), and `col = 0 .. width`
/// sweeps time monotonically from `0` to `duration_ms`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpectrogramData {
    pub width: u32,
    pub height: u32,
    pub min_freq_hz: f32,
    pub max_freq_hz: f32,
    pub min_db: f32,
    pub max_db: f32,
    pub duration_ms: u64,
    /// Explicitly documents pixel layout (`"row-major-top-to-bottom-high-to-low"`).
    pub layout: String,
    pub pixels: Vec<u8>,
}

/// Acoustic authenticity audit result aligned with `acousticAudit.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AcousticAuditReport {
    /// One of `TRUE_LOSSLESS`, `UPSCALED_LOSSY`, `SUSPECTED_TRANSCODE`, `HIGH_QUALITY_LOSSY`.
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuditError {
    InvalidInput(String),
    Io(String),
    Decode(String),
}

impl fmt::Display for AuditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidInput(msg) => write!(f, "invalid audit input: {msg}"),
            Self::Io(msg) => write!(f, "audit I/O error: {msg}"),
            Self::Decode(msg) => write!(f, "audio decode error: {msg}"),
        }
    }
}

impl std::error::Error for AuditError {}

impl From<crate::flac_remux::RemuxError> for AuditError {
    fn from(err: crate::flac_remux::RemuxError) -> Self {
        match err {
            crate::flac_remux::RemuxError::InvalidInput(msg) => Self::InvalidInput(msg),
            err => Self::Decode(err.to_string()),
        }
    }
}

fn hann_window(size: usize) -> Vec<f32> {
    (0..size)
        .map(|i| 0.5 * (1.0 - (TAU * i as f32 / size as f32).cos()))
        .collect()
}

fn select_window_offsets(total_samples: usize, fft_size: usize, max_windows: usize) -> Vec<usize> {
    if total_samples == 0 {
        return Vec::new();
    }
    if total_samples <= fft_size {
        return vec![0];
    }
    let last_start = total_samples - fft_size;
    let total_possible = last_start / AUDIT_HOP_SIZE + 1;
    if total_possible <= max_windows {
        return (0..total_possible)
            .map(|idx| idx * AUDIT_HOP_SIZE)
            .collect();
    }
    (0..max_windows)
        .map(|idx| {
            let num = idx as u128 * last_start as u128;
            let den = max_windows.saturating_sub(1).max(1);
            (num / den as u128) as usize
        })
        .collect()
}

fn validate_pcm(samples: &[f32], sample_rate: u32) -> Result<(), AuditError> {
    if sample_rate == 0 || samples.is_empty() {
        return Err(AuditError::InvalidInput(
            "samples must be non-empty with sample_rate > 0".into(),
        ));
    }
    if samples
        .iter()
        .any(|sample| sample.abs() > f32::MAX / AUDIT_FFT_SIZE as f32 || !sample.is_finite())
    {
        return Err(AuditError::InvalidInput(
            "PCM sample is outside the FFT input range".into(),
        ));
    }
    Ok(())
}

fn finalize_averaged_db_spectrum(power_accum: &[f64], window_count: usize) -> (Vec<f32>, f32) {
    let window_count = window_count.max(1) as f64;
    let mut db_bins = Vec::with_capacity(power_accum.len());
    let mut max_db = -140.0f32;
    for power in power_accum {
        let avg_power = (*power / window_count).max(1e-18);
        let db = (10.0 * avg_power.log10()) as f32;
        if db.is_finite() && db > max_db {
            max_db = db;
        }
        db_bins.push(db);
    }
    (db_bins, max_db)
}

fn compute_averaged_db_spectrum_from_windows(
    windows: &[Vec<f32>],
    sample_rate: u32,
    fft_size: usize,
) -> Result<(Vec<f32>, f32), AuditError> {
    if sample_rate == 0 || windows.is_empty() || windows.iter().all(Vec::is_empty) {
        return Err(AuditError::InvalidInput(
            "samples must be non-empty with sample_rate > 0".into(),
        ));
    }
    let mut planner = RealFftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(fft_size);
    let window = hann_window(fft_size);
    let window_sum: f32 = window.iter().sum::<f32>().max(1.0);
    let norm_scale = 2.0 / f64::from(window_sum);
    let bin_count = fft_size / 2 + 1;
    let mut power_accum = vec![0.0f64; bin_count];
    let mut input_buf = vec![0.0f32; fft_size];
    let mut spectrum_buf = fft.make_output_vec();
    let mut scratch = fft.make_scratch_vec();

    for samples in windows {
        let available = samples.len().min(fft_size);
        if available < fft_size {
            input_buf.fill(0.0);
        }
        for i in 0..available {
            let s = samples[i];
            if !s.is_finite() || s.abs() > f32::MAX / AUDIT_FFT_SIZE as f32 {
                return Err(AuditError::InvalidInput(
                    "PCM sample is outside the FFT input range".into(),
                ));
            }
            input_buf[i] = s * window[i];
        }
        fft.process_with_scratch(&mut input_buf, &mut spectrum_buf, &mut scratch)
            .map_err(|e| AuditError::Decode(format!("fft failed: {e}")))?;
        for (i, c) in spectrum_buf.iter().enumerate() {
            let mag = f64::from(c.re).hypot(f64::from(c.im)) * norm_scale;
            if !mag.is_finite() {
                return Err(AuditError::InvalidInput("PCM caused FFT overflow".into()));
            }
            power_accum[i] += mag * mag;
        }
    }

    Ok(finalize_averaged_db_spectrum(&power_accum, windows.len()))
}

fn compute_averaged_db_spectrum(
    samples: &[f32],
    sample_rate: u32,
    fft_size: usize,
) -> Result<(Vec<f32>, f32), AuditError> {
    validate_pcm(samples, sample_rate)?;
    let mut planner = RealFftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(fft_size);
    let window = hann_window(fft_size);
    let window_sum: f32 = window.iter().sum::<f32>().max(1.0);
    let bin_count = fft_size / 2 + 1;
    let mut power_accum = vec![0.0f64; bin_count];
    let offsets = select_window_offsets(samples.len(), fft_size, MAX_AUDIT_WINDOWS);
    let mut input_buf = vec![0.0f32; fft_size];
    let mut spectrum_buf = fft.make_output_vec();
    let mut scratch = fft.make_scratch_vec();

    for &start in &offsets {
        let available = (samples.len().saturating_sub(start)).min(fft_size);
        if available < fft_size {
            input_buf.fill(0.0);
        }
        for i in 0..available {
            input_buf[i] = samples[start + i] * window[i];
        }
        fft.process_with_scratch(&mut input_buf, &mut spectrum_buf, &mut scratch)
            .map_err(|e| AuditError::Decode(format!("fft failed: {e}")))?;
        let norm_scale = 2.0 / f64::from(window_sum);
        for (i, c) in spectrum_buf.iter().enumerate() {
            let mag = f64::from(c.re).hypot(f64::from(c.im)) * norm_scale;
            if !mag.is_finite() {
                return Err(AuditError::InvalidInput("PCM caused FFT overflow".into()));
            }
            power_accum[i] += mag * mag;
        }
    }

    Ok(finalize_averaged_db_spectrum(&power_accum, offsets.len()))
}

fn analyze_acoustic_spectrum(
    db_bins: &[f32],
    max_db: f32,
    sample_rate: u32,
    bit_depth: u32,
    bitrate_kbps: u32,
    codec: &str,
    container: &str,
) -> Result<AcousticAuditReport, AuditError> {
    let nyquist_hz = sample_rate as f32 * 0.5;
    if max_db < AUDIT_NOISE_FLOOR_DB {
        return Err(AuditError::InvalidInput(
            "PCM has no signal above the audit noise floor".into(),
        ));
    }
    let bin_count = db_bins.len();
    let freq_step = sample_rate as f32 / AUDIT_FFT_SIZE as f32;
    let threshold_db = (max_db - 42.0).max(AUDIT_NOISE_FLOOR_DB);

    // Highest bin sustaining meaningful spectral energy above noise floor / -42 dB threshold.
    let mut cutoff_bin = 0usize;
    for (bin, &db) in db_bins.iter().enumerate() {
        if db >= threshold_db {
            cutoff_bin = bin;
        }
    }
    let cutoff_hz = ((cutoff_bin as f32) * freq_step).min(nyquist_hz);

    // Linear-energy 99% roll-off frequency plus [20.5-22.05 kHz] vs [1-15 kHz] energy ratio.
    let mut total_energy = 0.0f64;
    let mut low_mid_energy = 0.0f64;
    let mut high_band_energy = 0.0f64;
    let mut linear_bins = Vec::with_capacity(bin_count);

    for (bin, &db) in db_bins.iter().enumerate() {
        let freq = bin as f32 * freq_step;
        let power = 10.0f64.powf((db as f64) / 10.0);
        linear_bins.push(power);
        total_energy += power;
        if (1_000.0..=15_000.0).contains(&freq) {
            low_mid_energy += power;
        }
        if (20_500.0..=22_050.0).contains(&freq) {
            high_band_energy += power;
        }
    }

    let mut cumulative = 0.0f64;
    let mut roll_off_hz = cutoff_hz;
    if total_energy > 0.0 {
        let target = total_energy * 0.99;
        for (bin, &power) in linear_bins.iter().enumerate() {
            cumulative += power;
            if cumulative >= target {
                roll_off_hz = (bin as f32 * freq_step).min(nyquist_hz);
                break;
            }
        }
    }

    let high_band_energy_ratio = if low_mid_energy > 0.0 {
        high_band_energy / low_mid_energy
    } else {
        0.0
    };

    // Match acousticAudit.ts / audioDsp.ts cutoff rules cleanly across sample rates.
    let expected_lossless_floor = nyquist_hz.min(20_200.0);
    let expected_rolloff_floor = nyquist_hz.min(19_500.0);
    let is_true_lossless = cutoff_hz >= expected_lossless_floor
        || (roll_off_hz >= expected_rolloff_floor && high_band_energy_ratio > 1e-6);

    let (verdict, confidence, reason) = if is_true_lossless {
        (
            VERDICT_TRUE_LOSSLESS.to_string(),
            0.94,
            format!(
                "Spectral shelf extends to {:.0} Hz (99% roll-off {:.0} Hz, Nyquist {:.0} Hz)",
                cutoff_hz, roll_off_hz, nyquist_hz
            ),
        )
    } else if cutoff_hz < 16_200.0 {
        (
            VERDICT_SUSPECTED_TRANSCODE.to_string(),
            0.91,
            format!(
                "Sharp brickwall cutoff at {:.0} Hz (< 16.2 kHz), consistent with low-bitrate lossy transcode",
                cutoff_hz
            ),
        )
    } else {
        (
            VERDICT_UPSCALED_LOSSY.to_string(),
            0.84,
            format!(
                "Spectral cutoff at {:.0} Hz below lossless ceiling ({:.0} Hz), indicative of 320 kbps lossy source",
                cutoff_hz, expected_lossless_floor
            ),
        )
    };

    let summary = format!(
        "{verdict}: cutoff {cutoff_hz:.0} Hz, roll-off {roll_off_hz:.0} Hz, {sample_rate} Hz / {bit_depth}-bit ({codec})"
    );

    Ok(AcousticAuditReport {
        verdict,
        cutoff_hz,
        roll_off_hz,
        nyquist_hz,
        high_band_energy_ratio,
        sample_rate,
        bit_depth,
        bitrate_kbps,
        codec: codec.to_string(),
        container: container.to_string(),
        is_true_lossless,
        confidence,
        reason,
        summary,
    })
}

/// Analyze decoded mono PCM samples directly against the acoustic cutoff/roll-off schema.
pub fn analyze_acoustic_samples(
    samples: &[f32],
    sample_rate: u32,
    bit_depth: u32,
    bitrate_kbps: u32,
    codec: &str,
    container: &str,
) -> Result<AcousticAuditReport, AuditError> {
    let (db_bins, max_db) = compute_averaged_db_spectrum(samples, sample_rate, AUDIT_FFT_SIZE)?;
    analyze_acoustic_spectrum(
        &db_bins,
        max_db,
        sample_rate,
        bit_depth,
        bitrate_kbps,
        codec,
        container,
    )
}

fn approx_bitrate_kbps(byte_len: u64, total_samples: u64, sample_rate: u32) -> u32 {
    if total_samples > 0 && sample_rate > 0 {
        let dur_s = total_samples as f64 / sample_rate as f64;
        if dur_s > 0.0 {
            ((byte_len as f64 * 8.0) / dur_s / 1000.0).round() as u32
        } else {
            0
        }
    } else {
        0
    }
}

fn is_lossy_audit_codec(codec: &str) -> bool {
    matches!(
        codec.to_ascii_uppercase().as_str(),
        "OPUS" | "VORBIS" | "AAC" | "MP3" | "MPEG"
    )
}

fn audit_from_lossy_metadata(
    meta: crate::audio_tags::RichAudioMetadata,
    decode_err: crate::flac_remux::RemuxError,
) -> Result<AcousticAuditReport, AuditError> {
    let upper_codec = meta.codec.to_ascii_uppercase();
    if !is_lossy_audit_codec(&upper_codec) {
        return Err(AuditError::Decode(decode_err.to_string()));
    }
    let sample_rate = if meta.sample_rate == 0 {
        44_100
    } else {
        meta.sample_rate
    };
    let nyquist_hz = sample_rate as f32 * 0.5;
    let bitrate = meta.average_bitrate_kbps;
    let bitrate_description = if bitrate == 0 {
        "bitrate unavailable".to_string()
    } else {
        format!("{bitrate} kbps")
    };
    let is_hq_lossy = bitrate == 0 || bitrate >= if upper_codec == "OPUS" { 128 } else { 192 };
    let (verdict, cutoff_hz, confidence, reason) = if is_hq_lossy {
        (
            VERDICT_HIGH_QUALITY_LOSSY.to_string(),
            nyquist_hz.min(20_000.0),
            if bitrate == 0 { 0.45 } else { 0.82 },
            format!(
                "{} stream in {} ({bitrate_description}). Verdict and frequency metrics are estimated from metadata.",
                meta.codec, meta.container
            ),
        )
    } else {
        (
            VERDICT_SUSPECTED_TRANSCODE.to_string(),
            15_500.0f32.min(nyquist_hz),
            0.78,
            format!(
                "Low-bitrate {} stream ({bitrate_description}) in {}. Verdict and frequency metrics are estimated from metadata.",
                meta.codec, meta.container
            ),
        )
    };
    let summary = format!(
        "{verdict}: {} / {} ({bitrate_description})",
        meta.container, meta.codec
    );
    Ok(AcousticAuditReport {
        verdict,
        cutoff_hz,
        roll_off_hz: cutoff_hz,
        nyquist_hz,
        high_band_energy_ratio: 0.0,
        sample_rate,
        bit_depth: meta.bit_depth,
        bitrate_kbps: bitrate,
        codec: meta.codec,
        container: meta.container,
        is_true_lossless: false,
        confidence,
        reason,
        summary,
    })
}

/// Audit encoded audio bytes by decoding PCM when lossless (FLAC / fMP4-FLAC / WAV)
/// or classifying lossy containers from container/bitrate metadata.
pub fn audit_audio_bytes(bytes: &[u8]) -> Result<AcousticAuditReport, AuditError> {
    if bytes.is_empty() {
        return Err(AuditError::InvalidInput("empty audio payload".into()));
    }
    let windowed = crate::flac_remux::decode_flac_audit_windows(bytes, AUDIT_FFT_SIZE, |total| {
        select_window_offsets(total, AUDIT_FFT_SIZE, MAX_AUDIT_WINDOWS)
    });
    match windowed {
        Ok(Some(audit_pcm)) => {
            let bitrate = approx_bitrate_kbps(
                bytes.len() as u64,
                audit_pcm.total_samples_per_channel,
                audit_pcm.sample_rate,
            );
            let (db_bins, max_db) = compute_averaged_db_spectrum_from_windows(
                &audit_pcm.windows,
                audit_pcm.sample_rate,
                AUDIT_FFT_SIZE,
            )?;
            analyze_acoustic_spectrum(
                &db_bins,
                max_db,
                audit_pcm.sample_rate,
                audit_pcm.bit_depth,
                bitrate,
                &audit_pcm.codec,
                &audit_pcm.container,
            )
        }
        Ok(None) => {
            let pcm = crate::flac_remux::decode_audio_bytes_to_mono(bytes)?;
            let bitrate = approx_bitrate_kbps(
                bytes.len() as u64,
                pcm.total_samples_per_channel,
                pcm.sample_rate,
            );
            analyze_acoustic_samples(
                &pcm.samples,
                pcm.sample_rate,
                pcm.bit_depth,
                bitrate,
                &pcm.codec,
                &pcm.container,
            )
        }
        Err(decode_err @ crate::flac_remux::RemuxError::UnsupportedFormat(_)) => {
            let meta = crate::audio_tags::read_audio_metadata_bytes(bytes, None);
            audit_from_lossy_metadata(meta, decode_err)
        }
        Err(err) => Err(err.into()),
    }
}

/// Audit an audio file on disk and return `AcousticAuditReport`.
///
/// Uses streaming seek/windowed I/O for native FLAC, WAV, and lossy containers
/// (MP3, Ogg, Opus, AAC) to avoid loading entire files into memory, falling back
/// to bounded reads for fMP4-FLAC or streams without header sample counts.
pub fn audit_audio_file(path: &Path) -> Result<AcousticAuditReport, AuditError> {
    use std::io::Read as _;

    let mut file = fs::File::open(path)
        .map_err(|e| AuditError::Io(format!("failed to read {}: {e}", path.display())))?;
    let file_size = file
        .metadata()
        .map_err(|e| AuditError::Io(format!("failed to read {}: {e}", path.display())))?
        .len();
    if file_size == 0 {
        return Err(AuditError::InvalidInput("empty audio payload".into()));
    }

    let mut magic = [0u8; 12];
    let mut magic_len = 0usize;
    while magic_len < magic.len() {
        let n = file
            .read(&mut magic[magic_len..])
            .map_err(|e| AuditError::Io(format!("failed to read {}: {e}", path.display())))?;
        if n == 0 {
            break;
        }
        magic_len += n;
    }
    let head = &magic[..magic_len];
    drop(file);

    let is_native_flac = head.starts_with(b"fLaC");
    let is_wav = head.len() >= 12 && &head[..4] == b"RIFF" && &head[8..12] == b"WAVE";
    if is_native_flac || is_wav {
        match crate::flac_remux::decode_flac_audit_windows_file(path, AUDIT_FFT_SIZE, |total| {
            select_window_offsets(total, AUDIT_FFT_SIZE, MAX_AUDIT_WINDOWS)
        }) {
            Ok(Some(audit_pcm)) => {
                let bitrate = approx_bitrate_kbps(
                    file_size,
                    audit_pcm.total_samples_per_channel,
                    audit_pcm.sample_rate,
                );
                let (db_bins, max_db) = compute_averaged_db_spectrum_from_windows(
                    &audit_pcm.windows,
                    audit_pcm.sample_rate,
                    AUDIT_FFT_SIZE,
                )?;
                return analyze_acoustic_spectrum(
                    &db_bins,
                    max_db,
                    audit_pcm.sample_rate,
                    audit_pcm.bit_depth,
                    bitrate,
                    &audit_pcm.codec,
                    &audit_pcm.container,
                );
            }
            Ok(None) => {}
            Err(err) => return Err(err.into()),
        }
    } else if head.starts_with(b"OggS")
        || head.starts_with(b"ID3")
        || crate::audio_tags::looks_like_mpeg_sync(head)
    {
        let meta = crate::audio_tags::read_audio_metadata_file_with_ext(path, None)
            .map_err(|e| AuditError::Io(e.to_string()))?;
        return audit_from_lossy_metadata(
            meta,
            crate::flac_remux::RemuxError::UnsupportedFormat(
                "Unsupported audio bitstream for pure-Rust PCM decoding".into(),
            ),
        );
    } else if head.len() >= 8 && &head[4..8] == b"ftyp" {
        let meta = crate::audio_tags::read_audio_metadata_file_with_ext(path, None)
            .map_err(|e| AuditError::Io(e.to_string()))?;
        if is_lossy_audit_codec(&meta.codec) {
            return audit_from_lossy_metadata(
                meta,
                crate::flac_remux::RemuxError::UnsupportedFormat(
                    "Unsupported audio bitstream for pure-Rust PCM decoding".into(),
                ),
            );
        }
    }

    let bytes = crate::audio_tags::read_file_bounded(path, crate::audio_tags::MAX_AUDIO_FILE_BYTES)
        .map_err(|e| AuditError::Io(format!("failed to read {}: {e}", path.display())))?;
    audit_audio_bytes(&bytes)
}

/// Hard upper bound enforced by [`audit_files_batch_bounded`] regardless of requested cap.
pub const MAX_BATCH_AUDIT_FILES: usize = 4096;
/// Recommended default file limit for bounded batch acoustic audits.
pub const DEFAULT_MAX_BATCH_AUDIT_FILES: usize = 1024;

/// Aggregated deterministic statistics across a batch of acoustic audit outcomes.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BatchAuditSummary {
    pub total_tracks: usize,
    pub authentic_lossless: usize,
    pub upsampled_or_transcoded: usize,
    pub lossy_or_downgraded: usize,
    pub inconclusive: usize,
    pub failed_count: usize,
    /// Fraction of `total_tracks` verified as authentic lossless (`0.0..=1.0`, `0.0` on empty).
    pub genuine_lossless_ratio: f64,
    pub min_cutoff_hz: Option<f32>,
    pub max_cutoff_hz: Option<f32>,
    pub median_cutoff_hz: Option<f32>,
}

/// Per-file outcome produced by [`audit_files_batch_bounded`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileAuditEntry {
    pub path: String,
    pub report: Option<AcousticAuditReport>,
    pub error: Option<String>,
}

/// Bounded batch audit output containing isolated per-file entries and batch stats.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BoundedBatchAuditReport {
    pub entries: Vec<FileAuditEntry>,
    pub summary: BatchAuditSummary,
    pub requested_files: usize,
    pub processed_files: usize,
    pub truncated_files: usize,
    pub applied_max_files: usize,
}

/// Results correspond one-to-one to input paths, including duplicates.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BatchAuditReport {
    pub results: Vec<Result<AcousticAuditReport, String>>,
    pub genuine_hires: usize,
    pub genuine_cd: usize,
    pub upscaled_lossy: usize,
    pub transcoded: usize,
    pub high_quality_lossy: usize,
    pub errors: usize,
}

impl BatchAuditReport {
    /// Compute aggregated verdict counts and cutoff statistics for this batch.
    pub fn summarize(&self) -> BatchAuditSummary {
        summarize_audit_results(&self.results)
    }
}

fn summarize_audit_iter<'a, I>(items: I) -> BatchAuditSummary
where
    I: Iterator<Item = Option<&'a AcousticAuditReport>>,
{
    let mut total_tracks = 0usize;
    let mut authentic_lossless = 0usize;
    let mut upsampled_or_transcoded = 0usize;
    let mut lossy_or_downgraded = 0usize;
    let mut inconclusive = 0usize;
    let mut failed_count = 0usize;
    let mut cutoffs = Vec::new();

    for item in items {
        total_tracks += 1;
        let Some(report) = item else {
            failed_count += 1;
            continue;
        };
        match report.verdict.as_str() {
            VERDICT_TRUE_LOSSLESS => authentic_lossless += 1,
            VERDICT_UPSCALED_LOSSY | VERDICT_SUSPECTED_TRANSCODE => upsampled_or_transcoded += 1,
            VERDICT_HIGH_QUALITY_LOSSY => lossy_or_downgraded += 1,
            _ => inconclusive += 1,
        }
        if report.cutoff_hz.is_finite() {
            cutoffs.push(if report.cutoff_hz == 0.0 {
                0.0
            } else {
                report.cutoff_hz
            });
        }
    }

    cutoffs.sort_by(f32::total_cmp);

    let (min_cutoff_hz, max_cutoff_hz, median_cutoff_hz) = if cutoffs.is_empty() {
        (None, None, None)
    } else {
        let len = cutoffs.len();
        let median = if len % 2 == 1 {
            cutoffs[len / 2]
        } else {
            let mid = len / 2;
            ((cutoffs[mid - 1] as f64 + cutoffs[mid] as f64) * 0.5) as f32
        };
        (Some(cutoffs[0]), Some(cutoffs[len - 1]), Some(median))
    };

    let genuine_lossless_ratio = if total_tracks == 0 {
        0.0
    } else {
        (authentic_lossless as f64 / total_tracks as f64).clamp(0.0, 1.0)
    };

    BatchAuditSummary {
        total_tracks,
        authentic_lossless,
        upsampled_or_transcoded,
        lossy_or_downgraded,
        inconclusive,
        failed_count,
        genuine_lossless_ratio,
        min_cutoff_hz,
        max_cutoff_hz,
        median_cutoff_hz,
    }
}

/// Aggregate a slice of per-file `Result` audit outcomes into deterministic batch stats.
pub fn summarize_audit_results(
    results: &[Result<AcousticAuditReport, String>],
) -> BatchAuditSummary {
    summarize_audit_iter(results.iter().map(|res| res.as_ref().ok()))
}

/// Aggregate a slice of successful [`AcousticAuditReport`] values into deterministic batch stats.
pub fn summarize_audit_reports(reports: &[AcousticAuditReport]) -> BatchAuditSummary {
    summarize_audit_iter(reports.iter().map(Some))
}

/// Aggregate a slice of [`FileAuditEntry`] items into deterministic batch stats.
pub fn summarize_file_audit_entries(entries: &[FileAuditEntry]) -> BatchAuditSummary {
    summarize_audit_iter(entries.iter().map(|entry| entry.report.as_ref()))
}

const MAX_BATCH_IN_FLIGHT_BYTES: u64 = 256 * 1024 * 1024;

struct ByteBudgetGuard<'a> {
    state: &'a (std::sync::Mutex<u64>, std::sync::Condvar),
    bytes: u64,
}

impl Drop for ByteBudgetGuard<'_> {
    fn drop(&mut self) {
        let (lock, cvar) = self.state;
        let mut used = lock.lock().unwrap_or_else(|e| e.into_inner());
        *used = used.saturating_sub(self.bytes);
        cvar.notify_all();
    }
}

fn acquire_batch_budget<'a>(
    state: &'a (std::sync::Mutex<u64>, std::sync::Condvar),
    bytes: u64,
) -> ByteBudgetGuard<'a> {
    let (lock, cvar) = state;
    let mut used = lock.lock().unwrap_or_else(|e| e.into_inner());
    while *used > 0 && used.saturating_add(bytes) > MAX_BATCH_IN_FLIGHT_BYTES {
        used = cvar.wait(used).unwrap_or_else(|e| e.into_inner());
    }
    *used = used.saturating_add(bytes);
    ByteBudgetGuard { state, bytes }
}

fn run_batch_workers<P: AsRef<Path> + Sync>(
    paths: &[P],
    max_parallel: usize,
) -> Vec<Result<AcousticAuditReport, String>> {
    let mut results = vec![Err(String::new()); paths.len()];
    let workers = max_parallel.clamp(1, 4).min(paths.len());
    let jobs = std::sync::Mutex::new(paths.iter().zip(&mut results));
    let budget = (std::sync::Mutex::new(0u64), std::sync::Condvar::new());
    let work = || loop {
        let job = jobs.lock().unwrap_or_else(|e| e.into_inner()).next();
        let Some((path, slot)) = job else { break };
        let path_ref = path.as_ref();
        let file_len = fs::metadata(path_ref).map(|m| m.len()).unwrap_or(0);
        let _guard = acquire_batch_budget(&budget, file_len);
        *slot =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| audit_audio_file(path_ref)))
                .map_err(|_| "Audio audit failed unexpectedly".to_string())
                .and_then(|result| result.map_err(|error| error.to_string()));
    };
    std::thread::scope(|scope| {
        for _ in 1..workers {
            if std::thread::Builder::new()
                .spawn_scoped(scope, work)
                .is_err()
            {
                break; // The caller can drain the queue if threads are unavailable.
            }
        }
        work();
    });
    results
}

/// Audit in input order with one to four concurrent decodes per batch, including
/// the caller. Zero requests serial execution. Each decode can hold 64 Mi samples.
/// True lossless above 16 bits or 48 kHz counts as hi-res, the rest as CD quality.
pub fn audit_files_batch<P: AsRef<Path> + Sync>(
    paths: &[P],
    max_parallel: usize,
) -> BatchAuditReport {
    let results = run_batch_workers(paths, max_parallel);
    let mut batch = BatchAuditReport {
        results,
        ..Default::default()
    };
    for result in &batch.results {
        match result {
            Err(_) => batch.errors += 1,
            Ok(report) => match report.verdict.as_str() {
                VERDICT_TRUE_LOSSLESS if report.bit_depth > 16 || report.sample_rate > 48_000 => {
                    batch.genuine_hires += 1
                }
                VERDICT_TRUE_LOSSLESS => batch.genuine_cd += 1,
                VERDICT_UPSCALED_LOSSY => batch.upscaled_lossy += 1,
                VERDICT_SUSPECTED_TRANSCODE => batch.transcoded += 1,
                _ => batch.high_quality_lossy += 1,
            },
        }
    }
    batch
}

/// Audit up to `max_files.min(MAX_BATCH_AUDIT_FILES)` files in input order, isolating
/// missing, corrupt, or unsupported files into structured per-file error entries.
pub fn audit_files_batch_bounded<P: AsRef<Path> + Sync>(
    paths: &[P],
    max_files: usize,
) -> BoundedBatchAuditReport {
    let applied_max_files = max_files.min(MAX_BATCH_AUDIT_FILES);
    let requested_files = paths.len();
    let bounded_paths = &paths[..requested_files.min(applied_max_files)];
    let raw_results = run_batch_workers(bounded_paths, 4);

    let entries: Vec<FileAuditEntry> = bounded_paths
        .iter()
        .zip(raw_results)
        .map(|(path, result)| {
            let (report, error) = match result {
                Ok(report) => (Some(report), None),
                Err(error) => (None, Some(error)),
            };
            FileAuditEntry {
                path: path.as_ref().to_string_lossy().into_owned(),
                report,
                error,
            }
        })
        .collect();

    let summary = summarize_file_audit_entries(&entries);
    let processed_files = entries.len();
    let truncated_files = requested_files.saturating_sub(processed_files);

    BoundedBatchAuditReport {
        entries,
        summary,
        requested_files,
        processed_files,
        truncated_files,
        applied_max_files,
    }
}

/// Build a 2D row-major dB-normalized STFT spectrogram directly from mono PCM samples.
///
/// Row `0` is `max_freq_hz` (top) down to `row = height - 1` = `min_freq_hz` (bottom).
/// Columns sweep monotonically from time `0` to `duration_ms`.
/// Each axis is limited to 8192 pixels, with at most 16 MiB of total pixel data.
pub fn build_spectrogram_from_samples(
    samples: &[f32],
    sample_rate: u32,
    width: u32,
    height: u32,
    range: SpectrogramRange,
) -> Result<SpectrogramData, AuditError> {
    validate_spectrogram_dimensions(width, height)?;
    validate_pcm(samples, sample_rate)?;
    let w = width as usize;
    let h = height as usize;
    let nyquist = sample_rate as f32 * 0.5;
    let (min_freq_hz, max_freq_hz) = match range {
        SpectrogramRange::Full => (0.0, nyquist),
        SpectrogramRange::Zoom => {
            let high = nyquist.min(22_050.0);
            let low = if high > 10_000.0 {
                10_000.0
            } else {
                high * 0.5
            };
            (low, high)
        }
    };
    let fft_size = 4096usize;
    let mut planner = RealFftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(fft_size);
    let window = hann_window(fft_size);
    let window_sum: f32 = window.iter().sum::<f32>().max(1.0);
    let norm_scale = 2.0 / window_sum;
    let bin_count = fft_size / 2 + 1;
    let freq_per_bin = sample_rate as f32 / fft_size as f32;

    let min_db = -100.0f32;
    let max_db = 0.0f32;
    let db_span = max_db - min_db;

    let mut input_buf = vec![0.0f32; fft_size];
    let mut spectrum_buf = fft.make_output_vec();
    let mut scratch = fft.make_scratch_vec();

    // Map each pixel row `[0..h)` cleanly onto overlapping `[start_bin..=end_bin]` ranges.
    let freq_span = max_freq_hz - min_freq_hz;
    let mut row_bin_ranges = Vec::with_capacity(h);
    for row in 0..h {
        let top_frac = 1.0 - (row as f32 / h as f32);
        let bot_frac = 1.0 - ((row + 1) as f32 / h as f32);
        let f_high = min_freq_hz + top_frac * freq_span;
        let f_low = min_freq_hz + bot_frac * freq_span;
        let b_low =
            ((f_low / freq_per_bin).floor() as isize).clamp(0, (bin_count - 1) as isize) as usize;
        let b_high =
            ((f_high / freq_per_bin).ceil() as isize).clamp(0, (bin_count - 1) as isize) as usize;
        row_bin_ranges.push((b_low.min(b_high), b_low.max(b_high)));
    }

    let mut pixels = vec![0u8; w * h];
    let max_start = samples.len().saturating_sub(fft_size);
    let mut previous_start = None;
    let mut bin_intensities = vec![0u8; bin_count];
    let mut column = vec![0u8; h];

    for col in 0..w {
        let start = if w <= 1 {
            0
        } else {
            (col as u128 * max_start as u128 / (w - 1) as u128) as usize
        };
        if previous_start != Some(start) {
            previous_start = Some(start);
            let avail = (samples.len() - start).min(fft_size);
            if avail < fft_size {
                input_buf.fill(0.0);
            }
            for i in 0..avail {
                input_buf[i] = samples[start + i] * window[i];
            }
            fft.process_with_scratch(&mut input_buf, &mut spectrum_buf, &mut scratch)
                .map_err(|e| AuditError::Decode(format!("spectrogram fft failed: {e}")))?;

            for (intensity, c) in bin_intensities.iter_mut().zip(&spectrum_buf) {
                let mag = (c.re * norm_scale).hypot(c.im * norm_scale);
                if !mag.is_finite() {
                    return Err(AuditError::InvalidInput("PCM caused FFT overflow".into()));
                }
                let db = 20.0 * mag.max(1e-6).log10();
                let norm = ((db - min_db) / db_span).clamp(0.0, 1.0);
                *intensity = (norm * 255.0).round() as u8;
            }
            for (intensity, &(b_low, b_high)) in column.iter_mut().zip(&row_bin_ranges) {
                *intensity = bin_intensities[b_low..=b_high]
                    .iter()
                    .copied()
                    .max()
                    .unwrap_or_default();
            }
        }
        for (row, &intensity) in column.iter().enumerate() {
            pixels[row * w + col] = intensity;
        }
    }

    let duration_ms =
        u64::try_from(samples.len() as u128 * 1000 / u128::from(sample_rate)).unwrap_or(u64::MAX);
    Ok(SpectrogramData {
        width,
        height,
        min_freq_hz,
        max_freq_hz,
        min_db,
        max_db,
        duration_ms,
        layout: "row-major-top-to-bottom-high-to-low".to_string(),
        pixels,
    })
}

fn validate_spectrogram_dimensions(width: u32, height: u32) -> Result<(), AuditError> {
    if width == 0
        || height == 0
        || width > MAX_SPECTROGRAM_AXIS
        || height > MAX_SPECTROGRAM_AXIS
        || u64::from(width) * u64::from(height) > MAX_SPECTROGRAM_PIXELS
    {
        return Err(AuditError::InvalidInput(
            "spectrogram dimensions exceed the supported bounds".into(),
        ));
    }
    Ok(())
}

/// Build a 2D spectrogram from encoded lossless audio bytes (Native FLAC / fMP4-FLAC / WAV).
pub fn build_spectrogram_from_bytes(
    bytes: &[u8],
    width: u32,
    height: u32,
    range: SpectrogramRange,
) -> Result<SpectrogramData, AuditError> {
    validate_spectrogram_dimensions(width, height)?;
    let pcm = crate::flac_remux::decode_audio_bytes_to_mono(bytes)?;
    build_spectrogram_from_samples(&pcm.samples, pcm.sample_rate, width, height, range)
}

/// Build a 2D spectrogram from an audio file on disk.
pub fn build_spectrogram_from_file(
    path: &Path,
    width: u32,
    height: u32,
    range: SpectrogramRange,
) -> Result<SpectrogramData, AuditError> {
    validate_spectrogram_dimensions(width, height)?;
    let bytes = crate::audio_tags::read_file_bounded(path, crate::audio_tags::MAX_AUDIO_FILE_BYTES)
        .map_err(|e| AuditError::Io(format!("failed to read {}: {e}", path.display())))?;
    build_spectrogram_from_bytes(&bytes, width, height, range)
}

#[cfg(test)]
mod audit_and_spectrogram_tests {
    use super::*;
    use crate::flac_remux::test_helpers::build_native_flac_from_i16;

    #[test]
    fn batch_preserves_order_duplicates_and_errors() {
        assert_eq!(
            audit_files_batch::<&str>(&[], 0),
            BatchAuditReport::default()
        );
        let dir = std::env::temp_dir().join(format!("at-batch-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let paths = [
            "cd", "bad", "low", "missing", "cd", "upscaled", "high", "mp3",
        ]
        .map(|name| dir.join(name));
        for (index, rate, frequency) in [
            (0, 44100, 21000.),
            (2, 44100, 14000.),
            (5, 44100, 18500.),
            (6, 64000, 25000.),
        ] {
            let pcm: Vec<_> = synth_sine_mix(rate, 0.1, &[(frequency, 0.9)])
                .into_iter()
                .map(|x| (x * 32767.) as i16)
                .collect();
            fs::write(&paths[index], build_native_flac_from_i16(&pcm, rate, 1024)).unwrap();
        }
        fs::write(&paths[1], b"fLaC").unwrap();
        let mut frame = vec![0; 1044];
        frame[..4].copy_from_slice(&[0xff, 0xfb, 0xe0, 0]);
        fs::write(&paths[7], frame.repeat(3)).unwrap();
        let serial = audit_files_batch(&paths, 0);
        let parallel = audit_files_batch(&paths, usize::MAX);
        fs::remove_dir_all(dir).unwrap();
        assert_eq!(serial, parallel);
        assert_eq!(serial.results.len(), paths.len());
        assert_eq!(serial.results[0], serial.results[4]);
        assert!(serial.results[1].is_err() && serial.results[3].is_err());
        assert_eq!(serial.genuine_cd, 2);
        assert_eq!(serial.genuine_hires, 1);
        assert_eq!(serial.transcoded, 1);
        assert_eq!(serial.upscaled_lossy, 1);
        assert_eq!(serial.errors, 2);
        assert_eq!(serial.high_quality_lossy, 1);
    }

    /// Run with --release -- --nocapture for timings. Only parity gates CI.
    #[test]
    fn benchmark_batch_audit() {
        let path = std::env::temp_dir().join(format!("at-bench-{}.flac", std::process::id()));
        let mut pcm = vec![0; 44100];
        pcm[2048] = 30000;
        fs::File::create_new(&path).unwrap();
        fs::write(&path, build_native_flac_from_i16(&pcm, 44100, 1024)).unwrap();
        let paths = [&path; 12];
        let measure = |workers| {
            let start = std::time::Instant::now();
            let batch = audit_files_batch(&paths, workers);
            eprintln!(
                "12 one-second FLAC audits with {workers} workers took {:?}",
                start.elapsed()
            );
            batch
        };
        let serial = measure(1);
        let parallel = measure(4);
        fs::remove_file(path).unwrap();
        assert_eq!(serial.errors, 0);
        assert_eq!(serial, parallel);
    }

    #[test]
    fn rejects_empty_and_nonfinite_pcm_before_analysis() {
        for samples in [&[][..], &[f32::NAN], &[f32::INFINITY], &[f32::NEG_INFINITY]] {
            assert!(matches!(
                analyze_acoustic_samples(samples, 44100, 16, 0, "PCM", "WAV"),
                Err(AuditError::InvalidInput(_))
            ));
        }
        let mut fft = Spectrum::new(512).unwrap();
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::MAX] {
            fft.input.fill(bad);
            assert_eq!(fft.transform(), Err(SpectrumError::TransformFailed));
        }
    }

    #[test]
    fn rejects_truncated_vorbis_identification_and_invalid_rates() {
        let mut page = vec![0; 58];
        page[..4].copy_from_slice(b"OggS");
        page[26..28].copy_from_slice(&[1, 30]);
        page[28..35].copy_from_slice(b"\x01vorbis");
        page[39] = 2;
        page[40..44].copy_from_slice(&44100u32.to_le_bytes());
        page[56..58].copy_from_slice(&[0xb8, 1]);
        assert_eq!(audit_audio_bytes(&page).unwrap().codec, "Vorbis");
        for len in 16..30 {
            page[27] = len as u8;
            assert!(matches!(
                audit_audio_bytes(&page[..28 + len]),
                Err(AuditError::Decode(_))
            ));
        }
        page[27] = 30;
        for rate in [0, u32::MAX] {
            page[40..44].copy_from_slice(&rate.to_le_bytes());
            assert!(matches!(
                audit_audio_bytes(&page),
                Err(AuditError::Decode(_))
            ));
        }
    }

    #[test]
    fn truncated_lossless_headers_never_produce_a_verdict() {
        let flac = build_native_flac_from_i16(&[1000; 64], 44100, 64);
        let dash =
            crate::flac_remux::test_helpers::build_synthetic_fmp4_flac(&[1000; 64], 44100, 64);
        for bytes in [flac, dash] {
            for end in 0..bytes.len() {
                assert!(
                    audit_audio_bytes(&bytes[..end]).is_err(),
                    "Accepted prefix of length {end}"
                );
            }
        }
    }

    fn synth_sine_mix(sample_rate: u32, seconds: f32, freqs_amps: &[(f32, f32)]) -> Vec<f32> {
        let len = (sample_rate as f32 * seconds) as usize;
        (0..len)
            .map(|n| {
                let t = n as f32 / sample_rate as f32;
                freqs_amps
                    .iter()
                    .map(|&(f, a)| a * (TAU * f * t).sin())
                    .sum::<f32>()
            })
            .collect()
    }

    fn audit_flac(samples: &[f32]) -> AcousticAuditReport {
        let pcm: Vec<_> = samples
            .iter()
            .map(|&sample| (sample * 32_767.0) as i16)
            .collect();
        let flac = build_native_flac_from_i16(&pcm, 44_100, 1024);
        audit_audio_bytes(&flac).unwrap()
    }

    fn assert_bounded_audit_metrics(report: &AcousticAuditReport) {
        assert_eq!(report.nyquist_hz, report.sample_rate as f32 / 2.0);
        assert!((0.0..=report.nyquist_hz).contains(&report.cutoff_hz));
        assert!((0.0..=report.nyquist_hz).contains(&report.roll_off_hz));
        assert!((0.0..=1.0).contains(&report.high_band_energy_ratio));
        assert!((0.0..=1.0).contains(&report.confidence));
        assert!(!report.reason.is_empty());
        assert!(report.summary.contains(&report.verdict));
    }

    #[test]
    fn audit_verdicts_distinguish_true_lossless_upscaled_and_transcode() {
        // Broadband + ultrasonic content above 20.5 kHz -> TRUE_LOSSLESS
        let lossless = synth_sine_mix(
            44_100,
            1.5,
            &[
                (440.0, 0.4),
                (5_000.0, 0.25),
                (14_000.0, 0.15),
                (21_000.0, 0.08),
            ],
        );
        let r_lossless = audit_flac(&lossless);
        assert_eq!(r_lossless.verdict, VERDICT_TRUE_LOSSLESS);
        assert!(r_lossless.is_true_lossless);
        assert!(r_lossless.cutoff_hz >= 20_200.0);
        assert!(r_lossless.high_band_energy_ratio > 1e-4);

        // Ceiling around 18.5 kHz (typical 320k MP3/AAC shelf) -> UPSCALED_LOSSY
        let upscaled = synth_sine_mix(44_100, 1.5, &[(440.0, 0.4), (18_500.0, 0.1)]);
        let r_upscaled = audit_flac(&upscaled);
        assert_eq!(r_upscaled.verdict, VERDICT_UPSCALED_LOSSY);
        assert!(!r_upscaled.is_true_lossless);

        // Low-pass cutoff at 14 kHz (e.g. 128k transcode) -> SUSPECTED_TRANSCODE
        let transcode = synth_sine_mix(44_100, 1.5, &[(440.0, 0.4), (14_000.0, 0.15)]);
        let r_transcode = audit_flac(&transcode);
        assert_eq!(r_transcode.verdict, VERDICT_SUSPECTED_TRANSCODE);
        assert!(!r_transcode.is_true_lossless);
        assert!(r_transcode.cutoff_hz < 16_200.0);
        for report in [&r_lossless, &r_upscaled, &r_transcode] {
            assert_bounded_audit_metrics(report);
        }
    }

    #[test]
    fn classifies_high_bitrate_mp3_as_high_quality_lossy() {
        for (rate_code, kbps, frame_len, verdict) in [
            (0xe0, 320, 1044, VERDICT_HIGH_QUALITY_LOSSY),
            (0x90, 128, 417, VERDICT_SUSPECTED_TRANSCODE),
        ] {
            let mut frame = vec![0; frame_len];
            frame[..4].copy_from_slice(&[0xff, 0xfb, rate_code, 0]);
            let report = audit_audio_bytes(&frame.repeat(3)).unwrap();
            assert_eq!(report.verdict, verdict);
            assert_eq!(report.codec, "MP3");
            assert_eq!(report.bitrate_kbps, kbps);
            assert_eq!(report.sample_rate, 44_100);
            assert!(!report.is_true_lossless);
            assert_bounded_audit_metrics(&report);
            assert!(report.reason.contains("estimated from metadata"));
        }
        assert!(audit_audio_bytes(b"OggS\0\0").is_err());
        assert!(audit_audio_bytes(b"fLaC\x80\0\0\x22").is_err());
    }

    #[test]
    fn spectrogram_accepts_exact_pixel_cap_and_rejects_one_over() {
        for range in [SpectrogramRange::Full, SpectrogramRange::Zoom] {
            let spec = build_spectrogram_from_samples(&[0.0], 16_000, 8192, 2048, range)
                .expect("exactly 16 MiB of pixels");
            let min_hz = if range == SpectrogramRange::Full {
                0.0
            } else {
                4_000.0
            };
            assert_eq!((spec.min_freq_hz, spec.max_freq_hz), (min_hz, 8_000.0));
            assert_eq!(spec.pixels.len(), 16 * 1024 * 1024);
            assert!(spec.pixels.iter().all(|&pixel| pixel == 0));
            for (width, height) in [(8193, 1), (1, 8193), (8192, 2049)] {
                assert!(matches!(
                    build_spectrogram_from_samples(&[0.0], 16_000, width, height, range),
                    Err(AuditError::InvalidInput(_))
                ));
            }
        }
    }

    #[test]
    fn rejects_invalid_pcm_and_bounds_silent_spectrograms() {
        for (samples, rate) in [
            (vec![], 44_100),
            (vec![0.1], 0),
            (vec![f32::NAN], 44_100),
            (vec![f32::INFINITY], 44_100),
            (vec![f32::MAX], 44_100),
        ] {
            assert!(matches!(
                build_spectrogram_from_samples(&samples, rate, 1, 1, SpectrogramRange::Full),
                Err(AuditError::InvalidInput(_))
            ));
        }
        for (width, height) in [(0, 1), (1, 0), (u32::MAX, u32::MAX), (8192, 8192)] {
            assert!(matches!(
                build_spectrogram_from_bytes(b"", width, height, SpectrogramRange::Zoom),
                Err(AuditError::InvalidInput(_))
            ));
        }

        assert!(audit_audio_bytes(&[]).is_err());
        let empty = build_native_flac_from_i16(&[], 32_000, 64);
        assert!(audit_audio_bytes(&empty).is_err());
        let silence = build_native_flac_from_i16(&[0; 320], 32_000, 64);
        assert!(matches!(
            audit_audio_bytes(&silence),
            Err(AuditError::InvalidInput(_))
        ));
        let spec = build_spectrogram_from_bytes(&silence, 7, 3, SpectrogramRange::Zoom).unwrap();
        assert_eq!((spec.min_freq_hz, spec.max_freq_hz), (10_000.0, 16_000.0));
        assert_eq!((spec.min_db, spec.max_db), (-100.0, 0.0));
        assert_eq!(spec.duration_ms, 10);
        assert_eq!(spec.pixels, vec![0; 21]);
    }

    #[test]
    fn spectrogram_full_and_zoom_locate_sine_peak_and_dimensions() {
        let tone = synth_sine_mix(44_100, 1.0, &[(15_000.0, 0.8)]);

        let full =
            build_spectrogram_from_samples(&tone, 44_100, 128, 64, SpectrogramRange::Full).unwrap();
        assert_eq!(full.width, 128);
        assert_eq!(full.height, 64);
        assert_eq!(full.pixels.len(), 128 * 64);
        assert_eq!(full.layout, "row-major-top-to-bottom-high-to-low");
        assert_eq!(full.min_freq_hz, 0.0);
        assert!((full.max_freq_hz - 22_050.0).abs() < 1.0);
        assert!(full.duration_ms >= 990);

        let zoom = build_spectrogram_from_samples(&tone, 44_100, 256, 128, SpectrogramRange::Zoom)
            .unwrap();
        assert_eq!(zoom.width, 256);
        assert_eq!(zoom.height, 128);
        assert_eq!(zoom.pixels.len(), 256 * 128);
        assert!((zoom.min_freq_hz - 10_000.0).abs() < 1.0);
        assert!((zoom.max_freq_hz - 22_050.0).abs() < 1.0);

        // Check mid-song column in Zoom: 15 kHz out of [10_000..22_050] sits around ~59% from top.
        let mid_col = 128usize;
        let mut best_row = 0usize;
        let mut best_val = 0u8;
        let mut min_val = u8::MAX;
        for row in 0..zoom.height as usize {
            let v = zoom.pixels[row * zoom.width as usize + mid_col];
            if v > best_val {
                best_val = v;
                best_row = row;
            }
            if v < min_val {
                min_val = v;
            }
        }
        assert!(
            best_val > 200,
            "expected strong peak in 15 kHz bin, got {best_val}"
        );
        assert!(
            best_val.saturating_sub(min_val) > 120,
            "expected dynamic range between tone and noise floor"
        );
        let expected_row =
            ((22_050.0 - 15_000.0) / (22_050.0 - 10_000.0) * zoom.height as f32) as usize;
        assert!(
            best_row.abs_diff(expected_row) <= 4,
            "peak row {best_row} far from expected {expected_row}"
        );
    }

    fn make_test_report(verdict: &str, cutoff_hz: f32) -> AcousticAuditReport {
        AcousticAuditReport {
            verdict: verdict.to_string(),
            cutoff_hz,
            roll_off_hz: cutoff_hz,
            nyquist_hz: 22_050.0,
            high_band_energy_ratio: 0.1,
            sample_rate: 44_100,
            bit_depth: 16,
            bitrate_kbps: 900,
            codec: "flac".to_string(),
            container: "flac".to_string(),
            is_true_lossless: verdict == VERDICT_TRUE_LOSSLESS,
            confidence: 0.9,
            reason: format!("detail:{verdict}"),
            summary: format!("{verdict} summary"),
        }
    }

    #[test]
    fn summarize_audit_results_handles_empty_batch_safely() {
        let summary = summarize_audit_results(&[]);
        assert_eq!(summary.total_tracks, 0);
        assert_eq!(summary.authentic_lossless, 0);
        assert_eq!(summary.upsampled_or_transcoded, 0);
        assert_eq!(summary.lossy_or_downgraded, 0);
        assert_eq!(summary.inconclusive, 0);
        assert_eq!(summary.failed_count, 0);
        assert_eq!(summary.genuine_lossless_ratio, 0.0);
        assert_eq!(summary.min_cutoff_hz, None);
        assert_eq!(summary.max_cutoff_hz, None);
        assert_eq!(summary.median_cutoff_hz, None);

        let empty_reports = summarize_audit_reports(&[]);
        assert_eq!(empty_reports, summary);
    }

    #[test]
    fn summarize_audit_results_counts_all_verdicts_and_failures() {
        let items = vec![
            Ok(make_test_report(VERDICT_TRUE_LOSSLESS, 21_500.0)),
            Ok(make_test_report(VERDICT_TRUE_LOSSLESS, 20_500.0)),
            Ok(make_test_report(VERDICT_UPSCALED_LOSSY, 16_000.0)),
            Ok(make_test_report(VERDICT_SUSPECTED_TRANSCODE, 17_500.0)),
            Ok(make_test_report(VERDICT_HIGH_QUALITY_LOSSY, 18_500.0)),
            Ok(make_test_report("UNKNOWN_CUSTOM_VERDICT", 19_000.0)),
            Err("decode failed".to_string()),
            Err("missing file".to_string()),
        ];

        let summary = summarize_audit_results(&items);
        assert_eq!(summary.total_tracks, 8);
        assert_eq!(summary.authentic_lossless, 2);
        assert_eq!(summary.upsampled_or_transcoded, 2);
        assert_eq!(summary.lossy_or_downgraded, 1);
        assert_eq!(summary.inconclusive, 1);
        assert_eq!(summary.failed_count, 2);
        assert!((summary.genuine_lossless_ratio - 0.25).abs() < 1e-12);
        assert_eq!(summary.min_cutoff_hz, Some(16_000.0));
        assert_eq!(summary.max_cutoff_hz, Some(21_500.0));
        // Sorted finite cutoffs (6 items): [16000, 17500, 18500, 19000, 20500, 21500]
        // Median = (18500 + 19000) / 2 = 18750.0
        assert_eq!(summary.median_cutoff_hz, Some(18_750.0));
    }

    #[test]
    fn summarize_audit_results_handles_odd_even_permutations_and_non_finite_cutoffs() {
        let odd = vec![
            make_test_report(VERDICT_TRUE_LOSSLESS, f32::NAN),
            make_test_report(VERDICT_HIGH_QUALITY_LOSSY, 20_000.0),
            make_test_report(VERDICT_UPSCALED_LOSSY, f32::INFINITY),
            make_test_report(VERDICT_TRUE_LOSSLESS, -0.0),
            make_test_report(VERDICT_SUSPECTED_TRANSCODE, f32::NEG_INFINITY),
            make_test_report(VERDICT_TRUE_LOSSLESS, 16_000.0),
        ];
        let mut reversed = odd.clone();
        reversed.reverse();

        let s1 = summarize_audit_reports(&odd);
        let s2 = summarize_audit_reports(&reversed);
        assert_eq!(s1, s2);
        assert_eq!(s1.min_cutoff_hz, Some(0.0));
        assert!(s1.min_cutoff_hz.unwrap().is_sign_positive());
        assert_eq!(s1.max_cutoff_hz, Some(20_000.0));
        // Finite cutoffs sorted: [0.0, 16000.0, 20000.0] -> median 16000.0
        assert_eq!(s1.median_cutoff_hz, Some(16_000.0));

        // Only non-finite cutoffs yields None for cutoff aggregates while keeping counts intact
        let non_finite_only = vec![
            make_test_report(VERDICT_TRUE_LOSSLESS, f32::NAN),
            make_test_report(VERDICT_HIGH_QUALITY_LOSSY, f32::INFINITY),
        ];
        let s3 = summarize_audit_reports(&non_finite_only);
        assert_eq!(s3.total_tracks, 2);
        assert_eq!(s3.authentic_lossless, 1);
        assert_eq!(s3.lossy_or_downgraded, 1);
        assert_eq!(s3.min_cutoff_hz, None);
        assert_eq!(s3.max_cutoff_hz, None);
        assert_eq!(s3.median_cutoff_hz, None);
    }

    #[test]
    fn audit_files_batch_bounded_isolates_errors_and_enforces_caps() {
        let dir = std::env::temp_dir().join("at_core_w16b_bounded_batch");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let lossless_path = dir.join("valid_lossless.flac");
        let lowpass_path = dir.join("valid_lowpass.flac");
        let corrupt_path = dir.join("corrupt.flac");
        let missing_path = dir.join("missing.flac");

        let full_band = synth_sine_mix(
            44_100,
            1.0,
            &[(440.0, 0.25), (4_000.0, 0.25), (19_500.0, 0.25)],
        );
        let full_pcm: Vec<i16> = full_band.iter().map(|&s| (s * 32_767.0) as i16).collect();
        std::fs::write(
            &lossless_path,
            build_native_flac_from_i16(&full_pcm, 44_100, 1024),
        )
        .unwrap();

        let low_band = synth_sine_mix(
            44_100,
            1.0,
            &[(440.0, 0.25), (1_500.0, 0.25), (4_000.0, 0.25)],
        );
        let low_pcm: Vec<i16> = low_band.iter().map(|&s| (s * 32_767.0) as i16).collect();
        std::fs::write(
            &lowpass_path,
            build_native_flac_from_i16(&low_pcm, 44_100, 1024),
        )
        .unwrap();

        std::fs::write(&corrupt_path, b"not-a-valid-flac-stream").unwrap();

        let all_paths = vec![
            lossless_path.clone(),
            corrupt_path.clone(),
            missing_path.clone(),
            lowpass_path.clone(),
        ];

        // 1. max_files = 0 processes nothing cleanly without aborting
        let zero = audit_files_batch_bounded(&all_paths, 0);
        assert_eq!(zero.requested_files, 4);
        assert_eq!(zero.processed_files, 0);
        assert_eq!(zero.truncated_files, 4);
        assert_eq!(zero.applied_max_files, 0);
        assert!(zero.entries.is_empty());
        assert_eq!(zero.summary.total_tracks, 0);

        // 2. Partial cap truncates deterministically while isolating the corrupt file error
        let capped = audit_files_batch_bounded(&all_paths, 2);
        assert_eq!(capped.requested_files, 4);
        assert_eq!(capped.processed_files, 2);
        assert_eq!(capped.truncated_files, 2);
        assert_eq!(capped.applied_max_files, 2);
        assert_eq!(capped.entries.len(), 2);
        assert!(capped.entries[0].report.is_some());
        assert!(capped.entries[0].error.is_none());
        assert!(capped.entries[1].report.is_none());
        assert!(capped.entries[1].error.is_some());
        assert_eq!(capped.summary.total_tracks, 2);
        assert_eq!(capped.summary.failed_count, 1);

        // 3. Large max_files clamps to MAX_BATCH_AUDIT_FILES and preserves mixed order
        let full = audit_files_batch_bounded(&all_paths, usize::MAX);
        assert_eq!(full.requested_files, 4);
        assert_eq!(full.processed_files, 4);
        assert_eq!(full.truncated_files, 0);
        assert_eq!(full.applied_max_files, MAX_BATCH_AUDIT_FILES);
        assert_eq!(full.entries.len(), 4);
        assert!(full.entries[0].report.is_some());
        assert!(full.entries[1].error.is_some());
        assert!(full.entries[2].error.is_some());
        assert!(full.entries[3].report.is_some());
        assert_eq!(full.summary.total_tracks, 4);
        assert_eq!(full.summary.failed_count, 2);
        assert_eq!(summarize_file_audit_entries(&full.entries), full.summary);
        assert!(full.summary.min_cutoff_hz.is_some());
        assert!(full.summary.max_cutoff_hz.is_some());
        assert!(full.summary.median_cutoff_hz.is_some());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn streaming_audit_audio_file_matches_audit_audio_bytes_parity() {
        let dir = std::env::temp_dir().join(format!(
            "at_core_stream_audit_parity_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // 1. Multi-window native FLAC (~2.5s @ 44.1kHz so windowed path runs)
        let flac_samples: Vec<i16> = synth_sine_mix(
            44_100,
            2.5,
            &[(440.0, 0.3), (8_000.0, 0.25), (20_200.0, 0.25)],
        )
        .into_iter()
        .map(|s| (s * 32_767.0) as i16)
        .collect();
        let flac_bytes = build_native_flac_from_i16(&flac_samples, 44_100, 1024);
        let flac_path = dir.join("track.flac");
        std::fs::write(&flac_path, &flac_bytes).unwrap();
        assert_eq!(
            audit_audio_file(&flac_path).unwrap(),
            audit_audio_bytes(&flac_bytes).unwrap()
        );

        // 2. Multi-window stereo 16-bit PCM WAV (~2.5s @ 48kHz)
        let wav_mono = synth_sine_mix(48_000, 2.5, &[(440.0, 0.3), (22_000.0, 0.25)]);
        let mut wav_data = Vec::with_capacity(wav_mono.len() * 4);
        for s in wav_mono {
            let sample = (s * 32_767.0) as i16;
            wav_data.extend_from_slice(&sample.to_le_bytes());
            wav_data.extend_from_slice(&sample.to_le_bytes());
        }
        let mut wav_bytes = Vec::new();
        wav_bytes.extend_from_slice(b"RIFF");
        wav_bytes.extend_from_slice(&(36u32 + wav_data.len() as u32).to_le_bytes());
        wav_bytes.extend_from_slice(b"WAVE");
        wav_bytes.extend_from_slice(b"fmt ");
        wav_bytes.extend_from_slice(&16u32.to_le_bytes());
        wav_bytes.extend_from_slice(&1u16.to_le_bytes()); // PCM
        wav_bytes.extend_from_slice(&2u16.to_le_bytes()); // stereo
        wav_bytes.extend_from_slice(&48_000u32.to_le_bytes());
        wav_bytes.extend_from_slice(&(48_000u32 * 4).to_le_bytes());
        wav_bytes.extend_from_slice(&4u16.to_le_bytes());
        wav_bytes.extend_from_slice(&16u16.to_le_bytes());
        wav_bytes.extend_from_slice(b"data");
        wav_bytes.extend_from_slice(&(wav_data.len() as u32).to_le_bytes());
        wav_bytes.extend_from_slice(&wav_data);
        let wav_path = dir.join("track.wav");
        std::fs::write(&wav_path, &wav_bytes).unwrap();
        assert_eq!(
            audit_audio_file(&wav_path).unwrap(),
            audit_audio_bytes(&wav_bytes).unwrap()
        );

        // 3. Raw CBR MP3 (320 kbps @ 44.1kHz, 128 KiB)
        let mut mp3_frame = vec![0u8; 1044];
        mp3_frame[..4].copy_from_slice(&[0xFF, 0xFB, 0xE0, 0x00]);
        let mp3_bytes = mp3_frame.repeat(128);
        let mp3_path = dir.join("track.mp3");
        std::fs::write(&mp3_path, &mp3_bytes).unwrap();
        assert_eq!(
            audit_audio_file(&mp3_path).unwrap(),
            audit_audio_bytes(&mp3_bytes).unwrap()
        );

        // 4. Ogg Opus (> 128 KiB so tail granule seek is exercised)
        let make_ogg_page = |granule: u64, seq: u32, payload: &[u8]| -> Vec<u8> {
            let mut segs = Vec::new();
            let mut rem = payload.len();
            while rem >= 255 {
                segs.push(255u8);
                rem -= 255;
            }
            segs.push(rem as u8);
            let mut page = Vec::with_capacity(27 + segs.len() + payload.len());
            page.extend_from_slice(b"OggS");
            page.push(0);
            page.push(0);
            page.extend_from_slice(&granule.to_le_bytes());
            page.extend_from_slice(&1u32.to_le_bytes());
            page.extend_from_slice(&seq.to_le_bytes());
            page.extend_from_slice(&0u32.to_le_bytes());
            page.push(segs.len() as u8);
            page.extend_from_slice(&segs);
            page.extend_from_slice(payload);
            page
        };
        let mut opus_head = Vec::new();
        opus_head.extend_from_slice(b"OpusHead");
        opus_head.push(1);
        opus_head.push(2);
        opus_head.extend_from_slice(&312u16.to_le_bytes());
        opus_head.extend_from_slice(&48_000u32.to_le_bytes());
        opus_head.extend_from_slice(&0u16.to_le_bytes());
        opus_head.push(0);
        let mut ogg_bytes = make_ogg_page(0, 0, &opus_head);
        for seq in 1..=25u32 {
            ogg_bytes.extend_from_slice(&make_ogg_page(
                u64::from(seq) * 48_000,
                seq,
                &vec![0x55u8; 6_000],
            ));
        }
        let ogg_path = dir.join("track.opus");
        std::fs::write(&ogg_path, &ogg_bytes).unwrap();
        assert_eq!(
            audit_audio_file(&ogg_path).unwrap(),
            audit_audio_bytes(&ogg_bytes).unwrap()
        );

        // 5. Empty & corrupt files preserve exact error variants
        let empty_path = dir.join("empty.flac");
        std::fs::write(&empty_path, b"").unwrap();
        assert_eq!(
            audit_audio_file(&empty_path),
            audit_audio_bytes(b"")
        );

        let corrupt_ogg_path = dir.join("corrupt.ogg");
        let corrupt_ogg = b"OggSnotvalidopusorvorbis";
        std::fs::write(&corrupt_ogg_path, corrupt_ogg).unwrap();
        assert_eq!(
            audit_audio_file(&corrupt_ogg_path),
            audit_audio_bytes(corrupt_ogg)
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
