// ArchiveTune (2026)
// © Rukamori — github.com/rukamori
// GPL-3.0 License | Contributors: see git history
// Do not remove or alter this notice. - Per GPL-3.0 Section 4 & Section 5

/// Real-time soft-knee feed-forward RMS/Peak compressor and makeup limiter.
#[derive(Debug, Clone)]
pub struct DynamicsCompressor {
    sample_rate: f32,
    threshold_db: f32,
    ratio: f32,
    knee_db: f32,
    attack_coeff: f32,
    release_coeff: f32,
    makeup_linear: f32,
    envelope_db: f32,
}

#[inline]
fn clamp_finite(value: f32, default: f32, min: f32, max: f32) -> f32 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        default
    }
}

impl DynamicsCompressor {
    pub fn new(
        sample_rate: i32,
        threshold_db: f32,
        ratio: f32,
        knee_db: f32,
        attack_ms: f32,
        release_ms: f32,
        makeup_db: f32,
    ) -> Self {
        let sr = (sample_rate.max(8_000)) as f32;
        let atk_s = clamp_finite(attack_ms, 10.0, 0.1, 500.0) * 0.001;
        let rel_s = clamp_finite(release_ms, 100.0, 5.0, 2_000.0) * 0.001;
        Self {
            sample_rate: sr,
            threshold_db: clamp_finite(threshold_db, -18.0, -60.0, 0.0),
            ratio: clamp_finite(ratio, 4.0, 1.0, 20.0),
            knee_db: clamp_finite(knee_db, 3.0, 0.0, 24.0),
            attack_coeff: (-1.0 / (atk_s * sr)).exp(),
            release_coeff: (-1.0 / (rel_s * sr)).exp(),
            makeup_linear: 10.0_f32.powf(clamp_finite(makeup_db, 0.0, -12.0, 24.0) / 20.0),
            envelope_db: -96.0,
        }
    }

    pub fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    pub fn reset(&mut self) {
        self.envelope_db = -96.0;
    }

    #[inline]
    fn gain_reduction_db(&self, input_db: f32) -> f32 {
        let half_knee = self.knee_db * 0.5;
        let over = input_db - self.threshold_db;
        let slope = 1.0 - (1.0 / self.ratio);
        if self.knee_db > 0.01 && over.abs() <= half_knee {
            let x = over + half_knee;
            (slope * x * x) / (2.0 * self.knee_db)
        } else if over > 0.0 {
            slope * over
        } else {
            0.0
        }
    }

    /// Processes interleaved normalized `f32` PCM samples in-place across linked stereo/multi channels.
    pub fn process_in_place(&mut self, samples: &mut [f32], channels: usize) {
        if samples.is_empty() || channels == 0 {
            return;
        }
        for frame in samples.chunks_exact_mut(channels) {
            let mut linked_peak = 0.0f32;
            for &s in frame.iter() {
                if s.is_finite() {
                    let a = s.abs();
                    if a > linked_peak {
                        linked_peak = a;
                    }
                }
            }
            let level_db = if linked_peak <= 1e-5 {
                -100.0
            } else {
                20.0 * linked_peak.log10()
            };
            let coeff = if level_db > self.envelope_db {
                self.attack_coeff
            } else {
                self.release_coeff
            };
            self.envelope_db = coeff * self.envelope_db + (1.0 - coeff) * level_db;

            let gr_db = self.gain_reduction_db(self.envelope_db);
            let gain = if gr_db == 0.0 {
                self.makeup_linear
            } else {
                10.0_f32.powf(-gr_db / 20.0) * self.makeup_linear
            };
            for s in frame.iter_mut() {
                let y = if s.is_finite() { *s * gain } else { 0.0 };
                *s = y.clamp(-1.0, 1.0);
            }
        }
    }
}

/// Streaming ReplayGain / track & album gain scanner accumulating block energies across chunks.
#[derive(Debug, Default, Clone)]
pub struct ReplayGainAccumulator {
    total_samples: u64,
    sum_squares: f64,
    max_peak: f32,
}

impl ReplayGainAccumulator {
    pub fn push_samples(&mut self, samples: &[f32]) {
        for &s in samples {
            if s.is_finite() {
                let a = s.abs();
                if a > self.max_peak {
                    self.max_peak = a;
                }
                self.sum_squares += (s as f64) * (s as f64);
                self.total_samples += 1;
            }
        }
    }

    pub fn reset(&mut self) {
        self.total_samples = 0;
        self.sum_squares = 0.0;
        self.max_peak = 0.0;
    }

    /// Computes `(recommended_gain_db, peak_linear, estimated_lufs)` targeting `target_lufs`.
    pub fn finalize(&self, target_lufs: f64) -> (f64, f32, f64) {
        if self.total_samples == 0 || self.sum_squares <= 1e-12 {
            return (0.0, 0.0, -70.0);
        }
        let mean_sq = self.sum_squares / (self.total_samples as f64);
        let approx_lufs = -0.691 + 10.0 * mean_sq.max(1e-12).log10();
        if !target_lufs.is_finite() {
            return (0.0, self.max_peak, approx_lufs);
        }
        let mut gain_db = (target_lufs - approx_lufs).clamp(-18.0, 12.0);
        if self.max_peak > 1e-6 {
            let max_headroom_db = -20.0 * (self.max_peak as f64).log10();
            if gain_db > max_headroom_db {
                gain_db = max_headroom_db;
            }
        }
        (gain_db, self.max_peak, approx_lufs)
    }
}

/// Reusable scratch buffers for allocation-free steady-state WSOLA time-stretching.
#[derive(Debug, Default, Clone)]
pub struct WsolaScratch {
    norm: Vec<f32>,
    window: Vec<f32>,
    window_len: usize,
}

impl WsolaScratch {
    pub fn new() -> Self {
        Self::default()
    }

    fn ensure_hann_window(&mut self, win_len: usize) {
        if self.window_len == win_len && self.window.len() == win_len {
            return;
        }
        self.window.clear();
        self.window
            .reserve(win_len.saturating_sub(self.window.capacity()));
        let denom = win_len as f32;
        for i in 0..win_len {
            let phase = std::f32::consts::PI * (i as f32) / denom;
            let s = phase.sin();
            self.window.push(s * s);
        }
        self.window_len = win_len;
    }
}

/// Time-domain WSOLA (Waveform Similarity Overlap-Add) pitch-preserving tempo scaler for mono PCM,
/// reusing `scratch` and writing into `out` to avoid steady-state heap allocations.
pub fn time_stretch_wsola_mono_into(
    input: &[f32],
    sample_rate: i32,
    tempo: f32,
    scratch: &mut WsolaScratch,
    out: &mut Vec<f32>,
) {
    out.clear();
    if input.is_empty() || sample_rate <= 0 {
        return;
    }
    if !tempo.is_finite() || tempo <= 0.0 {
        out.extend_from_slice(input);
        return;
    }
    let ratio = tempo.clamp(0.5, 2.0);
    if (ratio - 1.0).abs() < 1e-3 {
        out.extend_from_slice(input);
        return;
    }
    let win_len = (((sample_rate as f32) * 0.04).round() as usize).clamp(256, 4096) & !1usize;
    let half_win = win_len / 2;
    let search_tol = (half_win / 2).max(16);
    if input.len() <= win_len + search_tol {
        out.extend_from_slice(input);
        return;
    }

    let expected_len = ((input.len() as f32) / ratio).round().max(1.0) as usize;
    let buf_len = expected_len + win_len;
    out.resize(buf_len, 0.0);
    scratch.norm.clear();
    scratch.norm.resize(buf_len, 0.0);
    scratch.ensure_hann_window(win_len);

    let window = &scratch.window[..win_len];
    let norm = &mut scratch.norm[..buf_len];

    let mut out_pos = 0usize;
    let mut in_pos = 0usize;
    let syn_hop = half_win;
    let ana_hop = ((syn_hop as f32) * ratio).round().max(1.0) as usize;

    // Seed first frame cleanly
    for i in 0..win_len {
        let w = window[i];
        out[i] += input[i] * w;
        norm[i] += w;
    }
    out_pos += syn_hop;
    in_pos += ana_hop;

    while in_pos + win_len <= input.len() && out_pos + win_len <= buf_len {
        let min_cand = in_pos.saturating_sub(search_tol);
        let max_cand = (in_pos + search_tol).min(input.len() - win_len);
        let mut best_offset = in_pos;
        let mut best_corr = f32::NEG_INFINITY;

        // Cross-correlate overlap tail in output against candidate head
        let out_overlap = &out[out_pos..out_pos + half_win];
        for cand in (min_cand..=max_cand).step_by(2) {
            let cand_slice = &input[cand..cand + half_win];
            let mut dot = 0.0f32;
            let mut k = 0usize;
            while k < half_win {
                dot += out_overlap[k] * cand_slice[k];
                k += 2;
            }
            if dot > best_corr {
                best_corr = dot;
                best_offset = cand;
            }
        }

        let src_frame = &input[best_offset..best_offset + win_len];
        let dst_frame = &mut out[out_pos..out_pos + win_len];
        let norm_frame = &mut norm[out_pos..out_pos + win_len];
        for i in 0..win_len {
            let w = window[i];
            dst_frame[i] += src_frame[i] * w;
            norm_frame[i] += w;
        }
        out_pos += syn_hop;
        in_pos += ana_hop;
    }

    let final_len = out_pos.min(expected_len);
    for i in 0..final_len {
        if norm[i] > 1e-4 {
            out[i] /= norm[i];
        }
    }
    out.truncate(final_len);
}

/// Time-domain WSOLA (Waveform Similarity Overlap-Add) pitch-preserving tempo scaler for mono PCM.
pub fn time_stretch_wsola_mono(input: &[f32], sample_rate: i32, tempo: f32) -> Vec<f32> {
    let mut scratch = WsolaScratch::new();
    let mut out = Vec::new();
    time_stretch_wsola_mono_into(input, sample_rate, tempo, &mut scratch, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    #[test]
    fn compressor_attenuates_peaks_above_threshold() {
        let mut comp = DynamicsCompressor::new(48_000, -12.0, 4.0, 3.0, 1.0, 50.0, 0.0);
        let mut loud = vec![0.9f32; 4800];
        comp.process_in_place(&mut loud, 1);
        assert!(loud[4799] < 0.7);
    }

    #[test]
    fn wsola_stretches_length_proportionally() {
        let tone: Vec<f32> = (0..24_000)
            .map(|i| 0.5 * (TAU * 220.0 * (i as f32) / 48_000.0).sin())
            .collect();
        let faster = time_stretch_wsola_mono(&tone, 48_000, 1.5);
        assert!(faster.len() >= 14_000 && faster.len() <= 17_000);
        let slower = time_stretch_wsola_mono(&tone, 48_000, 0.75);
        assert!(slower.len() >= 29_000 && slower.len() <= 33_000);
    }

    #[test]
    fn replay_gain_caps_gain_to_prevent_clipping() {
        let mut acc = ReplayGainAccumulator::default();
        acc.push_samples(&[0.95f32, -0.95f32, 0.01f32, 0.01f32]);
        let (gain_db, peak, _) = acc.finalize(-5.0);
        assert!((peak - 0.95).abs() < 1e-5);
        assert!(gain_db <= 0.5);
    }

    #[test]
    fn handles_non_finite_parameters_safely() {
        let mut comp = DynamicsCompressor::new(
            48_000,
            f32::NAN,
            f32::NAN,
            f32::INFINITY,
            f32::NAN,
            f32::NEG_INFINITY,
            f32::NAN,
        );
        let mut buf = vec![0.5f32; 128];
        comp.process_in_place(&mut buf, 1);
        assert!(buf.iter().all(|v| v.is_finite()));

        let mut acc = ReplayGainAccumulator::default();
        acc.push_samples(&[0.2f32, -0.2f32]);
        let (gain_db, peak, lufs) = acc.finalize(f64::NAN);
        assert_eq!(gain_db, 0.0);
        assert!(peak.is_finite() && lufs.is_finite());

        let input = vec![0.1f32, 0.2, 0.3, 0.4];
        assert_eq!(time_stretch_wsola_mono(&input, 48_000, f32::NAN), input);
        assert_eq!(time_stretch_wsola_mono(&input, 48_000, 0.0), input);
        assert_eq!(time_stretch_wsola_mono(&input, 48_000, -1.5), input);
    }

    #[test]
    fn wsola_into_matches_allocating_api_and_reuses_buffers() {
        let tone: Vec<f32> = (0..24_000)
            .map(|i| 0.45 * (TAU * 330.0 * (i as f32) / 48_000.0).sin())
            .collect();

        let mut scratch = WsolaScratch::new();
        let mut out = Vec::new();

        for tempo in [0.75f32, 1.0, 1.5] {
            let expected = time_stretch_wsola_mono(&tone, 48_000, tempo);
            time_stretch_wsola_mono_into(&tone, 48_000, tempo, &mut scratch, &mut out);
            assert_eq!(out, expected, "mismatch for tempo={tempo}");
        }

        // Steady-state calls at the same tempo reuse output & scratch allocations without reallocation.
        time_stretch_wsola_mono_into(&tone, 48_000, 1.25, &mut scratch, &mut out);
        let out_ptr = out.as_ptr();
        let out_cap = out.capacity();
        let norm_ptr = scratch.norm.as_ptr();
        let win_ptr = scratch.window.as_ptr();

        time_stretch_wsola_mono_into(&tone, 48_000, 1.25, &mut scratch, &mut out);
        assert_eq!(out.as_ptr(), out_ptr);
        assert_eq!(out.capacity(), out_cap);
        assert_eq!(scratch.norm.as_ptr(), norm_ptr);
        assert_eq!(scratch.window.as_ptr(), win_ptr);
    }
}
