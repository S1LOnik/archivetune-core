// ArchiveTune (2026)
// © Rukamori — github.com/rukamori
// GPL-3.0 License | Contributors: see git history
// Do not remove or alter this notice. - Per GPL-3.0 Section 4 & Section 5

//! Pure-Rust dynamic cover-art color palette and obsidian-glass gradient extraction.
//!
//! Designed to power ArchiveTune's adaptive Now Playing backdrop and focus-mode accents
//! with guaranteed WCAG AA (`>= 4.5:1`) contrast against dark glass surfaces (`#151218`).

use serde::{Deserialize, Serialize};

/// ArchiveTune obsidian-glass dark surface (`#151218`).
pub const SURFACE_DARK_RGB: [u8; 3] = [21, 18, 24];

/// ArchiveTune high-contrast light foreground (`#faf6fc`).
pub const ON_DARK_RGB: [u8; 3] = [250, 246, 252];

const MONOCHROME_FALLBACK_HUE_DEG: f64 = 265.0;
const MONOCHROME_FALLBACK_SAT: f64 = 0.45;
const HUE_BINS: usize = 24;
const TARGET_SAMPLE_PIXELS: f64 = 4096.0;
const MIN_ACCENT_CONTRAST: f64 = 4.55;

/// Extracted adaptive cover-art palette and ambient backdrop gradient tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoverPalette {
    pub primary_rgb: [u8; 3],
    pub secondary_rgb: [u8; 3],
    pub accent_rgb: [u8; 3],
    pub on_accent_rgb: [u8; 3],
    pub gradient_top_rgb: [u8; 3],
    pub gradient_bottom_rgb: [u8; 3],
    pub is_dark: bool,
    pub source_pixels: u32,
}

#[derive(Default, Clone, Copy)]
struct HueBin {
    weight_sum: f64,
    cos_sum: f64,
    sin_sum: f64,
    sat_sum: f64,
}

/// Computes the WCAG 2.1 contrast ratio (`1.0..=21.0`) between two sRGB colors.
pub fn wcag_contrast_ratio(a: [u8; 3], b: [u8; 3]) -> f64 {
    let la = relative_luminance(a);
    let lb = relative_luminance(b);
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

#[inline]
fn srgb_channel_to_linear(channel: u8) -> f64 {
    let s = f64::from(channel) / 255.0;
    if s <= 0.04045 {
        s / 12.92
    } else {
        ((s + 0.055) / 1.055).powf(2.4)
    }
}

#[inline]
fn relative_luminance(rgb: [u8; 3]) -> f64 {
    0.2126 * srgb_channel_to_linear(rgb[0])
        + 0.7152 * srgb_channel_to_linear(rgb[1])
        + 0.0722 * srgb_channel_to_linear(rgb[2])
}

#[inline]
fn rgb_to_hsl(r: u8, g: u8, b: u8) -> (f64, f64, f64) {
    let rf = f64::from(r) / 255.0;
    let gf = f64::from(g) / 255.0;
    let bf = f64::from(b) / 255.0;

    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let delta = max - min;
    let l = (max + min) * 0.5;

    if delta <= 1e-9 {
        return (0.0, 0.0, l);
    }

    let s = if l < 0.5 {
        delta / (max + min)
    } else {
        delta / (2.0 - max - min)
    };

    let mut h = if (max - rf).abs() <= 1e-9 {
        ((gf - bf) / delta) % 6.0
    } else if (max - gf).abs() <= 1e-9 {
        (bf - rf) / delta + 2.0
    } else {
        (rf - gf) / delta + 4.0
    };
    h *= 60.0;
    if h < 0.0 {
        h += 360.0;
    }

    (h, s.clamp(0.0, 1.0), l.clamp(0.0, 1.0))
}

#[inline]
fn hsl_to_rgb(hue_deg: f64, sat: f64, light: f64) -> [u8; 3] {
    let h = hue_deg.rem_euclid(360.0);
    let s = sat.clamp(0.0, 1.0);
    let l = light.clamp(0.0, 1.0);

    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = l - c * 0.5;

    let (r1, g1, b1) = match h {
        h if h < 60.0 => (c, x, 0.0),
        h if h < 120.0 => (x, c, 0.0),
        h if h < 180.0 => (0.0, c, x),
        h if h < 240.0 => (0.0, x, c),
        h if h < 300.0 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };

    [
        ((r1 + m).clamp(0.0, 1.0) * 255.0).round() as u8,
        ((g1 + m).clamp(0.0, 1.0) * 255.0).round() as u8,
        ((b1 + m).clamp(0.0, 1.0) * 255.0).round() as u8,
    ]
}

fn bin_mean_hue(bin: &HueBin, idx: usize) -> f64 {
    if bin.cos_sum.hypot(bin.sin_sum) > 1e-9 {
        bin.sin_sum
            .atan2(bin.cos_sum)
            .to_degrees()
            .rem_euclid(360.0)
    } else {
        (idx as f64) * (360.0 / HUE_BINS as f64) + (180.0 / HUE_BINS as f64)
    }
}

fn ensure_dark_surface_contrast(hue_deg: f64, sat: f64, start_light: f64) -> [u8; 3] {
    let mut light = start_light.clamp(0.50, 0.94);
    let mut candidate = hsl_to_rgb(hue_deg, sat, light);
    while wcag_contrast_ratio(candidate, SURFACE_DARK_RGB) < MIN_ACCENT_CONTRAST && light < 0.96 {
        light = (light + 0.015).min(0.96);
        candidate = hsl_to_rgb(hue_deg, sat, light);
    }
    if wcag_contrast_ratio(candidate, SURFACE_DARK_RGB) < 4.5 {
        ON_DARK_RGB
    } else {
        candidate
    }
}

/// Extracts a deterministic, WCAG-safe adaptive color palette from raw RGBA8 pixel data.
///
/// Returns `None` if dimensions are zero, `rgba.len() != width * height * 4`,
/// or no sampled pixels have alpha `>= 128`.
pub fn extract_cover_palette_rgba(rgba: &[u8], width: u32, height: u32) -> Option<CoverPalette> {
    if width == 0 || height == 0 {
        return None;
    }
    let expected_len = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    if rgba.len() != expected_len {
        return None;
    }

    let total_pixels = u64::from(width) * u64::from(height);
    let step = ((total_pixels as f64 / TARGET_SAMPLE_PIXELS).sqrt().ceil() as usize).max(1);
    let w = width as usize;
    let h = height as usize;

    let mut bins = [HueBin::default(); HUE_BINS];
    let mut opaque_count = 0u32;
    let mut luma_sum = 0.0f64;

    let mut y = 0usize;
    while y < h {
        let row_base = y * w;
        let mut x = 0usize;
        while x < w {
            let idx = (row_base + x) * 4;
            let r = rgba[idx];
            let g = rgba[idx + 1];
            let b = rgba[idx + 2];
            let a = rgba[idx + 3];

            if a >= 128 {
                opaque_count = opaque_count.saturating_add(1);
                luma_sum +=
                    (0.2126 * f64::from(r) + 0.7152 * f64::from(g) + 0.0722 * f64::from(b)) / 255.0;

                let (hue_deg, sat, light) = rgb_to_hsl(r, g, b);
                let is_extreme_dark = light < 0.08;
                let is_extreme_white = light > 0.94 && sat < 0.15;
                let is_near_gray = sat < 0.12;

                if !is_extreme_dark && !is_extreme_white && !is_near_gray {
                    let weight = sat.powf(1.35) * (1.0 - (light - 0.52).abs() * 1.1).max(0.15);
                    let bin_idx =
                        ((hue_deg / (360.0 / HUE_BINS as f64)).floor() as usize).min(HUE_BINS - 1);
                    let rad = hue_deg.to_radians();
                    let bin = &mut bins[bin_idx];
                    bin.weight_sum += weight;
                    bin.cos_sum += weight * rad.cos();
                    bin.sin_sum += weight * rad.sin();
                    bin.sat_sum += weight * sat;
                }
            }
            x += step;
        }
        y += step;
    }

    if opaque_count == 0 {
        return None;
    }

    let is_dark = (luma_sum / f64::from(opaque_count)) < 0.48;

    let mut primary_bin: Option<usize> = None;
    let mut best_weight = 0.0f64;
    for (idx, bin) in bins.iter().enumerate() {
        if bin.weight_sum > best_weight {
            best_weight = bin.weight_sum;
            primary_bin = Some(idx);
        }
    }

    let (primary_hue, primary_sat, secondary_hue, secondary_sat) =
        if let Some(p_idx) = primary_bin.filter(|_| best_weight > 0.0) {
            let p_bin = &bins[p_idx];
            let p_hue = bin_mean_hue(p_bin, p_idx);
            let p_sat = (p_bin.sat_sum / p_bin.weight_sum).clamp(0.28, 0.88);

            let min_secondary_weight = p_bin.weight_sum * 0.08;
            let mut sec_bin: Option<usize> = None;
            let mut sec_weight = 0.0f64;
            for (idx, bin) in bins.iter().enumerate() {
                let raw_dist = idx.abs_diff(p_idx);
                let circ_dist = raw_dist.min(HUE_BINS - raw_dist);
                if circ_dist >= 2
                    && bin.weight_sum >= min_secondary_weight
                    && bin.weight_sum > sec_weight
                {
                    sec_weight = bin.weight_sum;
                    sec_bin = Some(idx);
                }
            }

            if let Some(s_idx) = sec_bin {
                let s_bin = &bins[s_idx];
                let s_hue = bin_mean_hue(s_bin, s_idx);
                let s_sat = (s_bin.sat_sum / s_bin.weight_sum).clamp(0.24, 0.82);
                (p_hue, p_sat, s_hue, s_sat)
            } else {
                (
                    p_hue,
                    p_sat,
                    (p_hue + 24.0) % 360.0,
                    (p_sat * 0.85).clamp(0.24, 0.80),
                )
            }
        } else {
            (
                MONOCHROME_FALLBACK_HUE_DEG,
                MONOCHROME_FALLBACK_SAT,
                (MONOCHROME_FALLBACK_HUE_DEG + 24.0) % 360.0,
                0.38,
            )
        };

    let primary_rgb = hsl_to_rgb(primary_hue, primary_sat.clamp(0.32, 0.78), 0.42);
    let secondary_rgb = hsl_to_rgb(secondary_hue, secondary_sat.clamp(0.28, 0.72), 0.36);
    let accent_rgb = ensure_dark_surface_contrast(primary_hue, primary_sat.clamp(0.42, 0.85), 0.68);
    let on_accent_rgb = if wcag_contrast_ratio(accent_rgb, SURFACE_DARK_RGB)
        >= wcag_contrast_ratio(accent_rgb, ON_DARK_RGB)
    {
        SURFACE_DARK_RGB
    } else {
        ON_DARK_RGB
    };
    let gradient_top_rgb = hsl_to_rgb(primary_hue, (primary_sat * 0.65).clamp(0.22, 0.58), 0.19);
    let gradient_bottom_rgb = hsl_to_rgb(
        secondary_hue,
        (secondary_sat * 0.48).clamp(0.14, 0.42),
        0.10,
    );

    Some(CoverPalette {
        primary_rgb,
        secondary_rgb,
        accent_rgb,
        on_accent_rgb,
        gradient_top_rgb,
        gradient_bottom_rgb,
        is_dark,
        source_pixels: opaque_count,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid_rgba(r: u8, g: u8, b: u8, a: u8, w: u32, h: u32) -> Vec<u8> {
        let mut out = Vec::with_capacity((w * h * 4) as usize);
        for _ in 0..(w * h) {
            out.extend_from_slice(&[r, g, b, a]);
        }
        out
    }

    #[test]
    fn rejects_invalid_dimensions_mismatched_buffers_and_fully_transparent() {
        assert!(extract_cover_palette_rgba(&[], 0, 10).is_none());
        assert!(extract_cover_palette_rgba(&[], 10, 0).is_none());
        assert!(extract_cover_palette_rgba(&[255, 0, 0, 255], 2, 2).is_none());
        let transparent = solid_rgba(200, 50, 80, 0, 8, 8);
        assert!(extract_cover_palette_rgba(&transparent, 8, 8).is_none());
    }

    #[test]
    fn extracts_vivid_two_tone_palette_deterministically() {
        let w = 64u32;
        let h = 64u32;
        let mut img = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for _ in 0..w {
                if y < 44 {
                    img.extend_from_slice(&[225, 45, 75, 255]); // crimson primary
                } else {
                    img.extend_from_slice(&[35, 195, 215, 255]); // cyan secondary
                }
            }
        }

        let p1 = extract_cover_palette_rgba(&img, w, h).expect("palette extracted");
        let p2 = extract_cover_palette_rgba(&img, w, h).expect("deterministic");
        assert_eq!(p1, p2);
        assert_eq!(p1.source_pixels, w * h);
        // Primary should stay red-dominant; secondary should stay cyan/blue-dominant.
        assert!(p1.primary_rgb[0] > p1.primary_rgb[1] && p1.primary_rgb[0] > p1.primary_rgb[2]);
        assert!(p1.secondary_rgb[2] > p1.secondary_rgb[0]);
        assert!(wcag_contrast_ratio(p1.accent_rgb, SURFACE_DARK_RGB) >= 4.5);
        assert!(wcag_contrast_ratio(p1.accent_rgb, p1.on_accent_rgb) >= 4.5);
    }

    #[test]
    fn monochrome_cover_uses_lavender_fallback_and_detects_brightness() {
        let dark_gray = solid_rgba(32, 32, 32, 255, 32, 32);
        let dark_pal = extract_cover_palette_rgba(&dark_gray, 32, 32).unwrap();
        assert!(dark_pal.is_dark);
        // Lavender fallback has blue > red > green
        assert!(dark_pal.accent_rgb[2] > dark_pal.accent_rgb[1]);
        assert!(wcag_contrast_ratio(dark_pal.accent_rgb, SURFACE_DARK_RGB) >= 4.5);

        let light_gray = solid_rgba(230, 230, 230, 255, 32, 32);
        let light_pal = extract_cover_palette_rgba(&light_gray, 32, 32).unwrap();
        assert!(!light_pal.is_dark);
        assert_eq!(light_pal.accent_rgb, dark_pal.accent_rgb);
    }

    #[test]
    fn guarantees_wcag_aa_contrast_across_all_hues() {
        for deg in (0..360).step_by(10) {
            let rgb = hsl_to_rgb(f64::from(deg), 0.85, 0.50);
            let img = solid_rgba(rgb[0], rgb[1], rgb[2], 255, 16, 16);
            let pal = extract_cover_palette_rgba(&img, 16, 16).expect("palette");
            let surface_contrast = wcag_contrast_ratio(pal.accent_rgb, SURFACE_DARK_RGB);
            let text_contrast = wcag_contrast_ratio(pal.accent_rgb, pal.on_accent_rgb);
            assert!(
                surface_contrast >= 4.5,
                "hue {deg} accent {:?} contrast {surface_contrast:.2} < 4.5",
                pal.accent_rgb
            );
            assert!(
                text_contrast >= 4.5,
                "hue {deg} on_accent {:?} contrast {text_contrast:.2} < 4.5",
                pal.on_accent_rgb
            );
        }
    }

    #[test]
    fn large_image_stride_caps_sampled_pixels_cleanly() {
        let img = solid_rgba(90, 140, 235, 255, 256, 256);
        let pal = extract_cover_palette_rgba(&img, 256, 256).expect("palette");
        assert!(pal.source_pixels <= 4096);
        assert!(pal.source_pixels >= 1024);
    }
}
