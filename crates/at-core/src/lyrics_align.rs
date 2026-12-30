// ArchiveTune (2026)
// © Rukamori — github.com/rukamori
// GPL-3.0 License | Contributors: see git history

//! Pure-Rust vocal-envelope lyrics alignment (`Level 2`).
//!
//! Takes decoded mono PCM samples (or a pre-computed envelope when `sample_rate < 1200`),
//! applies a 300–3400 Hz Butterworth bandpass filter to highlight vocal formants,
//! builds a 50 Hz (20 ms hop) normalized vocal-activity envelope with prefix sums,
//! and runs a coarse-to-fine grid search over `(tempo_ratio, offset_ms)` around an
//! optional Level 1 estimate to maximize vocal/lyric interval alignment:
//!
//! `t_scaled_ms = max(0, round(t_orig_ms / tempo_ratio + offset_ms))`

use serde::{Deserialize, Serialize};
use std::f64::consts::FRAC_1_SQRT_2;
use std::f64::consts::PI;

pub const MIN_TEMPO_RATIO: f64 = 0.65;
pub const MAX_TEMPO_RATIO: f64 = 1.60;
const ENVELOPE_HOP_MS: usize = 20; // 50 Hz vocal activity curve
const MAX_ENVELOPE_FRAMES: usize = 3_600_000 / ENVELOPE_HOP_MS;
const BANDPASS_LOW_HZ: f64 = 300.0;
const BANDPASS_HIGH_HZ: f64 = 3400.0;
const BOUNDARY_WINDOW_FRAMES: usize = 10; // 200 ms on each side of line edge

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LyricIntervalMs {
    pub start_ms: u32,
    pub end_ms: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LyricsAlignResult {
    pub tempo_ratio: f64,
    pub offset_ms: i32,
    pub confidence: f64,
}

#[derive(Debug, Clone, Copy)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl Biquad {
    fn highpass(sample_rate: f64, cutoff_hz: f64) -> Self {
        let w0 = 2.0 * PI * (cutoff_hz / sample_rate).clamp(0.0001, 0.49);
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * FRAC_1_SQRT_2);
        let a0 = 1.0 + alpha;
        Self {
            b0: ((1.0 + cos_w0) * 0.5) / a0,
            b1: (-(1.0 + cos_w0)) / a0,
            b2: ((1.0 + cos_w0) * 0.5) / a0,
            a1: (-2.0 * cos_w0) / a0,
            a2: (1.0 - alpha) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn lowpass(sample_rate: f64, cutoff_hz: f64) -> Self {
        let w0 = 2.0 * PI * (cutoff_hz / sample_rate).clamp(0.0001, 0.49);
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * FRAC_1_SQRT_2);
        let a0 = 1.0 + alpha;
        Self {
            b0: ((1.0 - cos_w0) * 0.5) / a0,
            b1: (1.0 - cos_w0) / a0,
            b2: ((1.0 - cos_w0) * 0.5) / a0,
            a1: (-2.0 * cos_w0) / a0,
            a2: (1.0 - alpha) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    #[inline(always)]
    fn process(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }
}

fn percentile_sorted(sorted: &[f64], q: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * q.clamp(0.0, 1.0)).round() as usize;
    sorted[idx]
}

fn compute_vocal_envelope(samples: &[f32], sample_rate: u32, track_duration_ms: u32) -> Vec<f64> {
    if samples.is_empty() || sample_rate == 0 {
        return Vec::new();
    }

    let sr = sample_rate as f64;
    let apply_bandpass = sr >= 1200.0;
    let mut hp = Biquad::highpass(sr, BANDPASS_LOW_HZ);
    let lp_cutoff = BANDPASS_HIGH_HZ.min(0.45 * sr);
    let mut lp = Biquad::lowpass(sr, lp_cutoff);

    let hop_samples = ((sr * (ENVELOPE_HOP_MS as f64 / 1000.0)).round() as usize).max(1);
    let expected_frames = (track_duration_ms as usize / ENVELOPE_HOP_MS).max(1);
    let raw_frames = samples.len().div_ceil(hop_samples);
    let n_frames = raw_frames.max(expected_frames);
    if n_frames > MAX_ENVELOPE_FRAMES {
        return Vec::new();
    }

    let mut env = vec![0.0_f64; n_frames];
    for (frame_idx, chunk) in samples.chunks(hop_samples).enumerate() {
        let mut sum_sq = 0.0_f64;
        if apply_bandpass {
            for &s in chunk {
                if !s.is_finite() {
                    return Vec::new();
                }
                let y = lp.process(hp.process(s as f64));
                sum_sq += y * y;
            }
        } else {
            for &s in chunk {
                if !s.is_finite() {
                    return Vec::new();
                }
                let x = s as f64;
                sum_sq += x * x;
            }
        }
        let rms = (sum_sq / chunk.len() as f64).sqrt();
        env[frame_idx] = rms;
    }

    // Light 5-tap triangular smoothing (~100 ms window) to bridge micro-syllables
    // while retaining sharp 150-300 ms phrase/pause boundaries.
    let mut smoothed = vec![0.0_f64; env.len()];
    for i in 0..env.len() {
        let mut acc = 0.0;
        let mut w_sum = 0.0;
        let weights = [0.1, 0.2, 0.4, 0.2, 0.1];
        for (k, &w) in weights.iter().enumerate() {
            let j = i as isize + (k as isize - 2);
            if j >= 0 && (j as usize) < env.len() {
                acc += env[j as usize] * w;
                w_sum += w;
            }
        }
        smoothed[i] = if w_sum > 0.0 { acc / w_sum } else { env[i] };
    }

    // Robust percentile normalization so noise floor sits near 0 and vocals near 1.
    let mut non_zero: Vec<f64> = smoothed.iter().copied().filter(|&v| v > 1e-9).collect();
    if non_zero.is_empty() {
        return vec![0.0; n_frames];
    }
    non_zero.sort_by(|a, b| a.total_cmp(b));
    let floor = percentile_sorted(&non_zero, 0.15);
    let ceil = percentile_sorted(&non_zero, 0.92).max(floor + 1e-6);
    let span = ceil - floor;

    for v in &mut smoothed {
        let norm = ((*v - floor) / span).clamp(0.0, 1.5);
        // Gentle square-root compression boosts quieter singing without clipping loud choruses.
        *v = norm.sqrt();
    }
    smoothed
}

struct EnvelopeStats {
    n: usize,
    prefix_v: Vec<f64>,
    mean_v: f64,
    denom_v: f64,
}

impl EnvelopeStats {
    fn from_envelope(env: &[f64]) -> Option<Self> {
        let n = env.len();
        if n < 25 {
            return None;
        }
        let mut prefix_v = Vec::with_capacity(n + 1);
        prefix_v.push(0.0);
        let mut sum = 0.0_f64;
        for &v in env {
            sum += v;
            prefix_v.push(sum);
        }
        let mean_v = sum / n as f64;
        let mut var_sum = 0.0_f64;
        for &v in env {
            let d = v - mean_v;
            var_sum += d * d;
        }
        let denom_v = var_sum.sqrt();
        if denom_v <= 1e-9 {
            return None;
        }
        Some(Self {
            n,
            prefix_v,
            mean_v,
            denom_v,
        })
    }

    #[inline(always)]
    fn range_sum(&self, a: usize, b: usize) -> f64 {
        let ca = a.min(self.n);
        let cb = b.min(self.n);
        if cb <= ca {
            return 0.0;
        }
        self.prefix_v[cb] - self.prefix_v[ca]
    }
}

#[inline(always)]
fn evaluate_candidate(
    stats: &EnvelopeStats,
    sorted_intervals: &[LyricIntervalMs],
    tempo_ratio: f64,
    offset_ms: i32,
) -> (f64, f64) {
    let n = stats.n;
    let n_f = n as f64;
    let hop_f = ENVELOPE_HOP_MS as f64;

    let mut active_frames: usize = 0;
    let mut sum_vm: f64 = 0.0;
    let mut total_mapped_frames: usize = 0;
    let mut in_bounds_frames: usize = 0;

    let mut cur_a: usize = 0;
    let mut cur_b: usize = 0;
    let mut has_open = false;

    let mut boundary_acc: f64 = 0.0;
    let mut boundary_count: usize = 0;

    for iv in sorted_intervals {
        let s_ms = (iv.start_ms as f64) / tempo_ratio + (offset_ms as f64);
        let e_ms = (iv.end_ms as f64) / tempo_ratio + (offset_ms as f64);
        if !s_ms.is_finite() || !e_ms.is_finite() {
            continue;
        }
        let s_raw = (s_ms / hop_f).floor() as i64;
        let e_raw = (e_ms / hop_f).ceil() as i64;
        let raw_len = usize::try_from(e_raw.saturating_sub(s_raw).max(1)).unwrap_or(usize::MAX);
        total_mapped_frames = total_mapped_frames.saturating_add(raw_len);

        let n_i64 = n as i64;
        if e_raw <= 0 || s_raw >= n_i64 {
            continue;
        }
        let a = s_raw.clamp(0, n_i64) as usize;
        let b = e_raw.clamp(0, n_i64) as usize;
        if b <= a {
            continue;
        }
        in_bounds_frames += b - a;

        // Boundary edge alignment reward: vocal rises entering start, falls leaving end.
        if b - a >= 4 {
            let bw = BOUNDARY_WINDOW_FRAMES.min((b - a) / 2);
            if a >= bw && a + bw <= n {
                let pre = stats.range_sum(a - bw, a) / bw as f64;
                let post = stats.range_sum(a, a + bw) / bw as f64;
                boundary_acc += post - pre;
                boundary_count += 1;
            }
            if b >= bw && b + bw <= n {
                let pre = stats.range_sum(b - bw, b) / bw as f64;
                let post = stats.range_sum(b, b + bw) / bw as f64;
                boundary_acc += pre - post;
                boundary_count += 1;
            }
        }

        if !has_open {
            cur_a = a;
            cur_b = b;
            has_open = true;
        } else if a <= cur_b {
            cur_b = cur_b.max(b);
        } else {
            active_frames += cur_b - cur_a;
            sum_vm += stats.range_sum(cur_a, cur_b);
            cur_a = a;
            cur_b = b;
        }
    }

    if has_open {
        active_frames += cur_b - cur_a;
        sum_vm += stats.range_sum(cur_a, cur_b);
    }

    if active_frames < 5 || active_frames >= n - 5 || total_mapped_frames == 0 {
        return (-1.0, -1.0);
    }

    let af_f = active_frames as f64;
    let p = af_f / n_f;
    let denom_m = (n_f * p * (1.0 - p)).sqrt();
    if denom_m <= 1e-9 {
        return (-1.0, -1.0);
    }

    let cov_num = sum_vm - af_f * stats.mean_v;
    let pearson_r = (cov_num / (stats.denom_v * denom_m)).clamp(-1.0, 1.0);

    let boundary_norm = if boundary_count > 0 && stats.mean_v > 1e-6 {
        (boundary_acc / (boundary_count as f64 * (stats.mean_v.max(0.15)))).clamp(-1.0, 1.0)
    } else {
        0.0
    };

    // Penalize degenerate alignments that push >25% of lyric runtime out of track bounds.
    let coverage = (in_bounds_frames as f64 / total_mapped_frames as f64).clamp(0.0, 1.0);
    let coverage_weight = if coverage >= 0.75 {
        1.0
    } else {
        (coverage / 0.75).max(0.1)
    };

    let raw_score = (0.78 * pearson_r + 0.22 * boundary_norm) * coverage_weight;
    (raw_score, pearson_r)
}

/// Align lyric line intervals `[(start_ms, end_ms)]` against mono PCM samples
/// using 300–3400 Hz vocal-envelope correlation and coarse-to-fine grid search.
/// An envelope exceeding one hour or containing non-finite PCM yields zero confidence.
pub fn align_lyrics_to_audio(
    samples: &[f32],
    sample_rate: u32,
    intervals: &[LyricIntervalMs],
    track_duration_ms: u32,
    initial_tempo_ratio: Option<f64>,
) -> LyricsAlignResult {
    let initial_tempo_ratio = initial_tempo_ratio.filter(|v| v.is_finite() && *v > 0.0);
    let center_ratio = initial_tempo_ratio
        .unwrap_or(1.0)
        .clamp(MIN_TEMPO_RATIO, MAX_TEMPO_RATIO);

    if samples.is_empty() || sample_rate == 0 || intervals.is_empty() || track_duration_ms < 1000 {
        return LyricsAlignResult {
            tempo_ratio: center_ratio,
            offset_ms: 0,
            confidence: 0.0,
        };
    }

    let mut sorted_intervals: Vec<LyricIntervalMs> = intervals
        .iter()
        .map(|iv| LyricIntervalMs {
            start_ms: iv.start_ms,
            end_ms: iv.end_ms.max(iv.start_ms.saturating_add(250)),
        })
        .collect();
    sorted_intervals.sort_by_key(|iv| (iv.start_ms, iv.end_ms));

    let env = compute_vocal_envelope(samples, sample_rate, track_duration_ms);
    let Some(stats) = EnvelopeStats::from_envelope(&env) else {
        return LyricsAlignResult {
            tempo_ratio: center_ratio,
            offset_ms: 0,
            confidence: 0.0,
        };
    };

    let (ratio_min, ratio_max) = if initial_tempo_ratio.is_some() {
        (
            (center_ratio - 0.16).max(MIN_TEMPO_RATIO),
            (center_ratio + 0.16).min(MAX_TEMPO_RATIO),
        )
    } else {
        (MIN_TEMPO_RATIO, MAX_TEMPO_RATIO)
    };

    let offset_bound_ms = (track_duration_ms / 5).clamp(4000, 12000) as i32;

    // Stage 1: Coarse grid
    let coarse_ratio_step = 0.01_f64;
    let coarse_offset_step: i32 = 100;
    let mut coarse_scores: Vec<f64> = Vec::new();
    let mut top_peaks: Vec<(f64, f64, i32, f64)> = Vec::new(); // (score, ratio, offset, pearson)

    let mut r = ratio_min;
    while r <= ratio_max + 1e-6 {
        let rc = r.clamp(MIN_TEMPO_RATIO, MAX_TEMPO_RATIO);
        let mut off = -offset_bound_ms;
        while off <= offset_bound_ms {
            let (raw_score, pearson) = evaluate_candidate(&stats, &sorted_intervals, rc, off);
            // Tiny tie-breaker toward center_ratio and smaller offset magnitude.
            let prior =
                0.002 * (rc - center_ratio).powi(2) + 0.0005 * ((off as f64) / 10000.0).powi(2);
            let score = raw_score - prior;
            coarse_scores.push(raw_score);
            top_peaks.push((score, rc, off, pearson));
            off += coarse_offset_step;
        }
        r += coarse_ratio_step;
    }

    if top_peaks.is_empty() {
        return LyricsAlignResult {
            tempo_ratio: center_ratio,
            offset_ms: 0,
            confidence: 0.0,
        };
    }

    top_peaks.sort_by(|a, b| b.0.total_cmp(&a.0));
    // Pick up to 6 diverse coarse peaks separated in (ratio, offset) space.
    let mut diverse_seeds: Vec<(f64, i32)> = Vec::new();
    for &(_, pr, poff, _) in &top_peaks {
        let too_close = diverse_seeds
            .iter()
            .any(|&(sr, soff)| (sr - pr).abs() < 0.018 && (soff - poff).abs() < 250);
        if !too_close {
            diverse_seeds.push((pr, poff));
            if diverse_seeds.len() >= 6 {
                break;
            }
        }
    }

    // Stage 2: Medium refinement around top diverse seeds
    let mut medium_best: Vec<(f64, f64, i32, f64)> = Vec::new();
    for &(seed_r, seed_off) in &diverse_seeds {
        let r0 = (seed_r - 0.016).max(MIN_TEMPO_RATIO);
        let r1 = (seed_r + 0.016).min(MAX_TEMPO_RATIO);
        let o0 = (seed_off - 240).max(-offset_bound_ms);
        let o1 = (seed_off + 240).min(offset_bound_ms);

        let mut rr = r0;
        while rr <= r1 + 1e-6 {
            let mut oo = o0;
            while oo <= o1 {
                let (raw_score, pearson) = evaluate_candidate(&stats, &sorted_intervals, rr, oo);
                let prior =
                    0.002 * (rr - center_ratio).powi(2) + 0.0005 * ((oo as f64) / 10000.0).powi(2);
                medium_best.push((raw_score - prior, rr, oo, pearson));
                oo += 25;
            }
            rr += 0.0025;
        }
    }
    medium_best.sort_by(|a, b| b.0.total_cmp(&a.0));

    // Stage 3: Fine refinement around top 2 medium peaks
    let mut best_score = f64::NEG_INFINITY;
    let mut best_raw = 0.0_f64;
    let mut best_pearson = 0.0_f64;
    let mut best_ratio = center_ratio;
    let mut best_offset = 0_i32;

    for &(_, mr, moff, _) in medium_best.iter().take(2) {
        let r0 = (mr - 0.004).max(MIN_TEMPO_RATIO);
        let r1 = (mr + 0.004).min(MAX_TEMPO_RATIO);
        let o0 = (moff - 50).max(-offset_bound_ms);
        let o1 = (moff + 50).min(offset_bound_ms);

        let mut rr = r0;
        while rr <= r1 + 1e-6 {
            let mut oo = o0;
            while oo <= o1 {
                let (raw_score, pearson) = evaluate_candidate(&stats, &sorted_intervals, rr, oo);
                let prior =
                    0.002 * (rr - center_ratio).powi(2) + 0.0005 * ((oo as f64) / 10000.0).powi(2);
                let score = raw_score - prior;
                if score > best_score {
                    best_score = score;
                    best_raw = raw_score;
                    best_pearson = pearson;
                    best_ratio = rr;
                    best_offset = oo;
                }
                oo += 10;
            }
            rr += 0.001;
        }
    }

    coarse_scores.sort_by(|a, b| a.total_cmp(b));
    let median_score = percentile_sorted(&coarse_scores, 0.50);
    let margin = (best_raw - median_score).max(0.0);
    let confidence = if best_pearson <= 0.05 {
        0.0
    } else {
        (0.65 * best_pearson.clamp(0.0, 1.0) + 0.35 * (margin / 0.35).clamp(0.0, 1.0))
            .clamp(0.0, 1.0)
    };

    // Snap negligible deviation when confidence is meaningful and ratio is virtually 1.0x
    let final_ratio = (best_ratio * 1000.0).round() / 1000.0;
    LyricsAlignResult {
        tempo_ratio: final_ratio.clamp(MIN_TEMPO_RATIO, MAX_TEMPO_RATIO),
        offset_ms: best_offset,
        confidence: (confidence * 1000.0).round() / 1000.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn make_synthetic_track(
        sample_rate: u32,
        track_duration_ms: u32,
        orig_intervals: &[LyricIntervalMs],
        true_tempo_ratio: f64,
        true_offset_ms: i32,
    ) -> Vec<f32> {
        let total_samples = ((track_duration_ms as f64 / 1000.0) * sample_rate as f64) as usize;
        let mut pcm = vec![0.0_f32; total_samples];

        // Background instrumentation outside vocal range: 90 Hz bass + 6000 Hz shimmer (filtered out by 300-3400Hz)
        // Plus mild 900 Hz room floor so noise floor is realistic.
        for (i, sample) in pcm.iter_mut().enumerate() {
            let t = i as f64 / sample_rate as f64;
            let bass = 0.25 * (2.0 * PI * 90.0 * t).sin();
            let high = 0.10 * (2.0 * PI * 6000.0 * t).sin();
            let floor = 0.02 * (2.0 * PI * 750.0 * t).sin();
            *sample = (bass + high + floor) as f32;
        }

        // Render synthetic vocal formants (600 Hz + 1250 Hz + 2200 Hz) inside transformed lyric intervals:
        // t_audio_ms = t_orig_ms / true_tempo_ratio + true_offset_ms
        for iv in orig_intervals {
            let start_audio_ms = (iv.start_ms as f64) / true_tempo_ratio + (true_offset_ms as f64);
            let end_audio_ms = (iv.end_ms as f64) / true_tempo_ratio + (true_offset_ms as f64);
            if end_audio_ms <= 0.0 || start_audio_ms >= track_duration_ms as f64 {
                continue;
            }
            let s_idx = ((start_audio_ms.max(0.0) / 1000.0) * sample_rate as f64) as usize;
            let e_idx = (((end_audio_ms.min(track_duration_ms as f64)) / 1000.0)
                * sample_rate as f64)
                .min(total_samples as f64) as usize;
            for (i, sample) in pcm.iter_mut().enumerate().take(e_idx).skip(s_idx) {
                let t = i as f64 / sample_rate as f64;
                let vocal = 0.45 * (2.0 * PI * 620.0 * t).sin()
                    + 0.30 * (2.0 * PI * 1350.0 * t).sin()
                    + 0.15 * (2.0 * PI * 2400.0 * t).sin();
                *sample += vocal as f32;
            }
        }
        pcm
    }

    fn base_lyric_intervals() -> Vec<LyricIntervalMs> {
        // 16 distinct vocal phrases spanning ~6s to ~158s inside a 165s original track
        let lines = [
            (6_000, 10_500),
            (12_000, 17_200),
            (18_500, 24_000),
            (26_000, 31_500),
            (38_000, 44_200),
            (46_000, 52_000),
            (54_000, 60_500),
            (63_000, 69_000),
            (78_000, 84_500),
            (86_000, 92_000),
            (94_500, 101_000),
            (103_000, 110_000),
            (120_000, 127_500),
            (130_000, 137_000),
            (140_000, 147_500),
            (150_000, 158_000),
        ];
        lines
            .into_iter()
            .map(|(start_ms, end_ms)| LyricIntervalMs { start_ms, end_ms })
            .collect()
    }

    #[test]
    fn aligns_sped_up_120_with_trimmed_intro_minus_1500ms() {
        let intervals = base_lyric_intervals();
        // Original 165s sped up 1.20x (~137.5s) with 1500ms intro trimmed from audio => offset = -1500ms
        let duration_ms = 136_000;
        let pcm = make_synthetic_track(16_000, duration_ms, &intervals, 1.20, -1500);

        let t0 = Instant::now();
        let res = align_lyrics_to_audio(&pcm, 16_000, &intervals, duration_ms, Some(1.18));
        let elapsed = t0.elapsed();

        assert!(
            (res.tempo_ratio - 1.20).abs() <= 0.015,
            "expected tempo_ratio near 1.20, got {:?} (elapsed {:?})",
            res,
            elapsed
        );
        assert!(
            (res.offset_ms - (-1500)).abs() <= 160,
            "expected offset_ms near -1500, got {:?}",
            res
        );
        assert!(
            res.confidence >= 0.70,
            "expected high confidence, got {:?}",
            res
        );
        assert!(
            elapsed.as_millis() < 250,
            "expected < 250ms execution, took {:?}",
            elapsed
        );
    }

    #[test]
    fn aligns_sped_up_120_with_plus_1500ms_intro_shift() {
        let intervals = base_lyric_intervals();
        let duration_ms = 140_000;
        let pcm = make_synthetic_track(16_000, duration_ms, &intervals, 1.20, 1500);

        let res = align_lyrics_to_audio(&pcm, 16_000, &intervals, duration_ms, Some(1.17));
        assert!(
            (res.tempo_ratio - 1.20).abs() <= 0.015,
            "expected tempo_ratio near 1.20, got {:?}",
            res
        );
        assert!(
            (res.offset_ms - 1500).abs() <= 160,
            "expected offset_ms near +1500, got {:?}",
            res
        );
        assert!(
            res.confidence >= 0.70,
            "expected high confidence, got {:?}",
            res
        );
    }

    #[test]
    fn aligns_slowed_085() {
        let intervals = base_lyric_intervals();
        // Original 165s slowed to 0.85x (~194s) with slight +400ms reverb lead
        let duration_ms = 195_000;
        let pcm = make_synthetic_track(16_000, duration_ms, &intervals, 0.85, 400);

        let res = align_lyrics_to_audio(&pcm, 16_000, &intervals, duration_ms, Some(0.84));
        assert!(
            (res.tempo_ratio - 0.85).abs() <= 0.015,
            "expected tempo_ratio near 0.85, got {:?}",
            res
        );
        assert!(
            (res.offset_ms - 400).abs() <= 160,
            "expected offset_ms near 400, got {:?}",
            res
        );
        assert!(
            res.confidence >= 0.70,
            "expected high confidence, got {:?}",
            res
        );
    }

    #[test]
    fn aligns_normal_100() {
        let intervals = base_lyric_intervals();
        let duration_ms = 165_000;
        let pcm = make_synthetic_track(16_000, duration_ms, &intervals, 1.00, 0);

        let res = align_lyrics_to_audio(&pcm, 16_000, &intervals, duration_ms, Some(1.00));
        assert!(
            (res.tempo_ratio - 1.00).abs() <= 0.01,
            "expected tempo_ratio near 1.00, got {:?}",
            res
        );
        assert!(
            res.offset_ms.abs() <= 120,
            "expected offset_ms near 0, got {:?}",
            res
        );
        assert!(
            res.confidence >= 0.70,
            "expected high confidence, got {:?}",
            res
        );
    }

    #[test]
    fn handles_empty_or_short_inputs_gracefully() {
        let intervals = base_lyric_intervals();
        let res = align_lyrics_to_audio(&[], 16_000, &intervals, 120_000, Some(1.15));
        assert_eq!(res.tempo_ratio, 1.15);
        assert_eq!(res.offset_ms, 0);
        assert_eq!(res.confidence, 0.0);

        let silent = vec![0.0_f32; 16_000 * 10];
        let res_silent = align_lyrics_to_audio(&silent, 16_000, &intervals, 10_000, Some(0.85));
        assert_eq!(res_silent.tempo_ratio, 0.85);
        assert_eq!(res_silent.confidence, 0.0);
    }

    #[test]
    fn malformed_tempo_hints_use_the_unconstrained_search() {
        let intervals = base_lyric_intervals();
        let duration_ms = 113_000;
        let pcm = make_synthetic_track(1_000, duration_ms, &intervals, 1.48, 0);
        let expected = align_lyrics_to_audio(&pcm, 1_000, &intervals, duration_ms, None);
        assert!((expected.tempo_ratio - 1.48).abs() < 0.03, "{expected:?}");
        for hint in [f64::NAN, f64::INFINITY, 0.0, -1.0] {
            assert_eq!(
                align_lyrics_to_audio(&pcm, 1_000, &intervals, duration_ms, Some(hint)),
                expected
            );
        }
        for (sample, duration) in [(f32::NAN, duration_ms), (0.25, u32::MAX)] {
            let result = align_lyrics_to_audio(&[sample; 100], 1_000, &intervals, duration, None);
            assert_eq!(
                result,
                LyricsAlignResult {
                    tempo_ratio: 1.0,
                    offset_ms: 0,
                    confidence: 0.0
                }
            );
        }
    }

    #[test]
    fn evaluate_candidate_handles_u32_max_intervals_without_overflow() {
        let env: Vec<f64> = (0..40)
            .map(|i| if i % 2 == 0 { 0.1 } else { 0.9 })
            .collect();
        let stats = EnvelopeStats::from_envelope(&env).expect("valid envelope");
        let intervals = [
            LyricIntervalMs {
                start_ms: 0,
                end_ms: u32::MAX,
            },
            LyricIntervalMs {
                start_ms: u32::MAX - 10,
                end_ms: u32::MAX,
            },
        ];
        let (score, coverage) = evaluate_candidate(&stats, &intervals, 0.5, 0);
        assert!(score.is_finite());
        assert!(coverage.is_finite());
    }
}
