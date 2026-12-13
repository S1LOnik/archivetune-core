#[path = "../../at-uniffi/tests/common/mod.rs"]
mod common;

use archivetune_core as ffi;
use at_napi as node;
use napi::{Status, bindgen_prelude::Float32Array};

fn assert_audit_parity(path: &str, verdict: &str) {
    let node = node::audit_audio_file(path.into()).unwrap();
    let ffi = ffi::audit_audio_file(path.into()).unwrap();
    assert_eq!(node.verdict, verdict);
    assert_eq!(node.verdict, ffi.verdict);
    assert_eq!(node.cutoff_hz, f64::from(ffi.cutoff_hz));
    assert_eq!(node.roll_off_hz, f64::from(ffi.roll_off_hz));
    assert_eq!(node.nyquist_hz, f64::from(ffi.nyquist_hz));
    assert_eq!(node.high_band_energy_ratio, ffi.high_band_energy_ratio);
    assert_eq!(node.sample_rate, ffi.sample_rate);
    assert_eq!(node.bit_depth, ffi.bit_depth);
    assert_eq!(node.bitrate_kbps, ffi.bitrate_kbps);
    assert_eq!(node.codec, ffi.codec);
    assert_eq!(node.container, ffi.container);
    assert_eq!(node.is_true_lossless, ffi.is_true_lossless);
    assert_eq!(node.confidence, f64::from(ffi.confidence));
    assert_eq!(node.reason, ffi.reason);
    assert_eq!(node.summary, ffi.summary);
}

#[test]
fn spectra_match_both_bindings_at_frequency_and_size_boundaries() {
    let bands = [
        (
            node::SpectrogramRange::Full,
            ffi::SpectrogramRange::Full,
            48_000,
            (0.0, 24_000.0),
        ),
        (
            node::SpectrogramRange::Zoom,
            ffi::SpectrogramRange::Zoom,
            48_000,
            (10_000.0, 22_050.0),
        ),
        (
            node::SpectrogramRange::Zoom,
            ffi::SpectrogramRange::Zoom,
            16_000,
            (4_000.0, 8_000.0),
        ),
    ];
    for (node_range, ffi_range, rate, bounds) in bands {
        let samples: Vec<_> = (0..4096)
            .map(|index| (std::f32::consts::TAU * 0.375 * index as f32).sin())
            .collect();
        let input = Float32Array::new(samples.clone());
        let node = node::generate_spectrogram_from_pcm(input, rate, 17, 81, node_range).unwrap();
        let ffi = ffi::generate_spectrogram_from_pcm(samples, rate, 17, 81, ffi_range).unwrap();
        assert_eq!((node.min_freq_hz, node.max_freq_hz), bounds);
        assert_eq!(
            (node.min_freq_hz, node.max_freq_hz),
            (ffi.min_freq_hz, ffi.max_freq_hz)
        );
        assert_eq!((node.min_db, node.max_db), (ffi.min_db, ffi.max_db));
        assert_eq!((node.width, node.height), (ffi.width, ffi.height));
        assert_eq!(node.duration_ms.get_u64(), (false, ffi.duration_ms, true));
        assert_eq!(node.layout, ffi.layout);
        assert_eq!(node.pixels.as_ref(), ffi.pixels);
        assert!(node.pixels.as_ref().iter().any(|&pixel| pixel > 0));
    }

    for (samples, rate, width, height) in [
        (vec![0.0], 48_000, 8192, 2049),
        (vec![0.0], 48_000, 8193, 1),
        (vec![f32::NAN], 48_000, 1, 1),
        (vec![0.0], 0, 1, 1),
    ] {
        let node = node::generate_spectrogram_from_pcm(
            Float32Array::new(samples.clone()),
            rate,
            width,
            height,
            node::SpectrogramRange::Full,
        );
        let ffi = ffi::generate_spectrogram_from_pcm(
            samples,
            rate,
            width,
            height,
            ffi::SpectrogramRange::Full,
        );
        let (Some(node_error), Err(ffi::AtCoreError::InvalidInput { msg })) = (node.err(), ffi)
        else {
            panic!("Both bindings should reject invalid spectrogram input");
        };
        assert_eq!(node_error.status, Status::InvalidArg);
        assert!(node_error.reason.ends_with(&msg));
    }
}

#[test]
fn remux_audit_and_metadata_match_both_bindings() {
    let dir = std::env::temp_dir().join(format!("at-napi-audio-parity-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let input = dir.join("input.m4a").to_str().unwrap().to_owned();
    let first_flac = dir.join("first.flac").to_str().unwrap().to_owned();
    let second_flac = dir.join("second.flac").to_str().unwrap().to_owned();
    let pcm: Vec<_> = (0..4096)
        .map(|index| (28_000.0 * (std::f32::consts::TAU * 0.475 * index as f32).sin()) as i16)
        .collect();
    let frame = common::build_verbatim_mono_4096_frame(0, &pcm);
    let mut dash = common::build_synthetic_fmp4_flac(&[frame], 4096);
    std::fs::write(&input, &dash).unwrap();

    let node = node::remux_fmp4_to_flac(input.clone(), first_flac.clone()).unwrap();
    let ffi = ffi::remux_fmp4_to_flac(input.clone(), second_flac.clone()).unwrap();
    assert_eq!(node.sample_rate, ffi.sample_rate);
    assert_eq!(node.channels, ffi.channels);
    assert_eq!(node.frame_count.get_u64(), (false, ffi.frame_count, true));
    assert_eq!(
        node.total_samples.get_u64(),
        (false, ffi.total_samples, true)
    );
    assert_eq!(
        std::fs::read(&first_flac).unwrap(),
        std::fs::read(&second_flac).unwrap()
    );

    let node = node::verify_flac_integrity(first_flac.clone()).unwrap();
    let ffi = ffi::verify_flac_integrity(second_flac.clone()).unwrap();
    assert!(node.valid && ffi.valid);
    assert_eq!(
        node.decoded_total_samples.get_u64(),
        (false, ffi.decoded_total_samples, true)
    );

    assert_audit_parity(&first_flac, "TRUE_LOSSLESS");
    let paths = vec![first_flac.clone(), String::new(), input.clone()];
    let desktop = node::audit_files_batch(paths.clone(), 2);
    let android = ffi::audit_files_batch(paths.clone(), 2);
    assert_eq!((desktop.genuine_cd, desktop.errors), (2, 1));
    assert_eq!((android.genuine_cd, android.errors), (2, 1));
    assert_eq!(desktop.results.len(), paths.len());
    assert_eq!(android.results.len(), paths.len());
    for ((a, b), path) in desktop.results.iter().zip(&android.results).zip(&paths) {
        assert_eq!(&a.path, path);
        assert_eq!(&b.path, path);
        assert_eq!(a.error, b.error);
        assert_eq!(a.error.is_some(), path.is_empty());
        assert_eq!(a.report.is_some(), !path.is_empty());
        assert_eq!(
            a.report.as_ref().map(|r| &r.verdict),
            b.report.as_ref().map(|r| &r.verdict)
        );
    }

    // Bounded batch audit + summary parity (including truncation & error isolation)
    let bounded_desktop = node::audit_files_batch_bounded(paths.clone(), 2);
    let bounded_android = ffi::audit_files_batch_bounded(paths.clone(), 2);
    assert_eq!(bounded_desktop.requested_files, 3);
    assert_eq!(bounded_desktop.processed_files, 2);
    assert_eq!(bounded_desktop.truncated_files, 1);
    assert_eq!(bounded_desktop.applied_max_files, 2);
    assert_eq!(bounded_android.requested_files, 3);
    assert_eq!(bounded_android.processed_files, 2);
    assert_eq!(bounded_android.truncated_files, 1);
    assert_eq!(bounded_android.applied_max_files, 2);
    assert_eq!(bounded_desktop.summary.total_tracks, 2);
    assert_eq!(bounded_desktop.summary.failed_count, 1);
    assert_eq!(bounded_desktop.summary.authentic_lossless, 1);
    assert_eq!(bounded_android.summary.total_tracks, 2);
    assert_eq!(bounded_android.summary.failed_count, 1);
    assert_eq!(bounded_android.summary.authentic_lossless, 1);
    assert!((bounded_desktop.summary.genuine_lossless_ratio - 0.5).abs() < 1e-12);
    assert!((bounded_android.summary.genuine_lossless_ratio - 0.5).abs() < 1e-12);
    assert_eq!(
        bounded_desktop.summary.median_cutoff_hz,
        bounded_android.summary.median_cutoff_hz
    );

    let full_desktop = node::audit_files_batch_bounded(paths.clone(), 16);
    let full_android = ffi::audit_files_batch_bounded(paths, 16);
    let summarized_desktop = node::summarize_audit_results(full_desktop.entries.clone());
    let summarized_android = ffi::summarize_audit_results(full_android.entries.clone());
    assert_eq!(summarized_desktop.total_tracks, 3);
    assert_eq!(summarized_desktop.authentic_lossless, 2);
    assert_eq!(summarized_desktop.failed_count, 1);
    assert_eq!(summarized_android.total_tracks, 3);
    assert_eq!(summarized_android.authentic_lossless, 2);
    assert_eq!(summarized_android.failed_count, 1);
    assert_eq!(
        summarized_desktop.min_cutoff_hz,
        full_desktop.summary.min_cutoff_hz
    );
    assert_eq!(
        summarized_desktop.max_cutoff_hz,
        full_desktop.summary.max_cutoff_hz
    );
    assert_eq!(
        summarized_desktop.median_cutoff_hz,
        full_desktop.summary.median_cutoff_hz
    );

    let reports_desktop: Vec<_> = full_desktop
        .entries
        .into_iter()
        .filter_map(|entry| entry.report)
        .collect();
    let reports_android: Vec<_> = full_android
        .entries
        .into_iter()
        .filter_map(|entry| entry.report)
        .collect();
    let report_summary_desktop = node::summarize_audit_reports(reports_desktop);
    let report_summary_android = ffi::summarize_audit_reports(reports_android);
    assert_eq!(report_summary_desktop.total_tracks, 2);
    assert_eq!(report_summary_android.total_tracks, 2);
    assert_eq!(
        report_summary_desktop.median_cutoff_hz,
        report_summary_android.median_cutoff_hz
    );

    let empty_desktop = node::summarize_audit_results(Vec::new());
    let empty_android = ffi::summarize_audit_results(Vec::new());
    assert_eq!(empty_desktop.total_tracks, 0);
    assert_eq!(empty_desktop.genuine_lossless_ratio, 0.0);
    assert_eq!(empty_desktop.median_cutoff_hz, None);
    assert_eq!(empty_android.total_tracks, 0);
    assert_eq!(empty_android.genuine_lossless_ratio, 0.0);
    assert_eq!(empty_android.median_cutoff_hz, None);
    let audit_input = dir.join("audit.m4a");
    for (cutoff, verdict) in [
        (18_500.0, "UPSCALED_LOSSY"),
        (14_000.0, "SUSPECTED_TRANSCODE"),
    ] {
        let samples: Vec<_> = (0..4096)
            .map(|index| {
                let phase = std::f32::consts::TAU * index as f32 / 44_100.0;
                (13_000.0 * (phase * 440.0).sin() + 4000.0 * (phase * cutoff).sin()) as i16
            })
            .collect();
        let frame = common::build_verbatim_mono_4096_frame(0, &samples);
        std::fs::write(
            &audit_input,
            common::build_synthetic_fmp4_flac(&[frame], 4096),
        )
        .unwrap();
        assert_audit_parity(audit_input.to_str().unwrap(), verdict);
    }
    let mp3 = dir.join("audit.mp3");
    let mut frame = vec![0; 1044];
    frame[..4].copy_from_slice(&[0xff, 0xfb, 0xe0, 0]);
    std::fs::write(&mp3, frame.repeat(3)).unwrap();
    assert_audit_parity(mp3.to_str().unwrap(), "HIGH_QUALITY_LOSSY");

    let title = "夜の歌 🎶";
    let synced = "[00:00.01]夜の歌";
    let plain = "夜の歌";
    let gain = "-3.1 dB";
    let written = node::write_flac_metadata(
        first_flac.clone(),
        node::FlacMetadataWriteInput {
            title: Some(title.into()),
            synced_lyrics: Some(synced.into()),
            plain_lyrics: Some(plain.into()),
            replaygain_track_gain: Some(gain.into()),
            ..Default::default()
        },
    )
    .unwrap();
    let ffi = ffi::read_audio_metadata(first_flac.clone()).unwrap();
    let read = node::read_audio_metadata(first_flac.clone()).unwrap();
    assert_eq!(written.title.as_deref(), Some(title));
    assert_eq!(read.title, ffi.title);
    assert_eq!(read.synced_lyrics.as_deref(), Some(synced));
    assert_eq!(read.synced_lyrics, ffi.synced_lyrics);
    assert_eq!(read.plain_lyrics, ffi.plain_lyrics);
    assert_eq!(read.replaygain_track_gain, ffi.replaygain_track_gain);
    assert_eq!(read.integrated_lufs, ffi.integrated_lufs);

    let before = std::fs::read(&first_flac).unwrap();
    let oversized_cover = vec![0; at_core::audio_tags::MAX_FLAC_METADATA_BLOCK + 1];
    let rejected = node::write_flac_metadata(
        first_flac.clone(),
        node::FlacMetadataWriteInput {
            cover_art_bytes: Some(oversized_cover.into()),
            ..Default::default()
        },
    );
    assert!(rejected.err().unwrap().reason.contains("cover art"));
    assert_eq!(std::fs::read(&first_flac).unwrap(), before);

    dash.pop();
    std::fs::write(&input, dash).unwrap();
    let node_error = node::remux_fmp4_to_flac(input.clone(), first_flac.clone())
        .err()
        .unwrap();
    let Err(ffi::AtCoreError::CorruptContainer { msg }) =
        ffi::remux_fmp4_to_flac(input, second_flac)
    else {
        panic!("UniFFI should report a corrupt container");
    };
    assert!(node_error.reason.ends_with(&msg));
    assert_eq!(std::fs::read(&first_flac).unwrap(), before);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn alignment_handles_nonfinite_pcm_and_tempo_hints_consistently() {
    for bad_pcm in [false, true] {
        let samples: Vec<_> = (0..16_000)
            .map(|index| {
                if bad_pcm && index == 0 {
                    f32::NAN
                } else if (4000..12_000).contains(&index) {
                    0.5 * (index as f32).sin()
                } else {
                    0.0
                }
            })
            .collect();
        let node = node::align_lyrics_to_audio(
            Float32Array::new(samples.clone()),
            8_000,
            vec![node::NapiLyricInterval {
                start_ms: 500,
                end_ms: 1500,
            }],
            2000,
            Some(f64::NAN),
        );
        let ffi = ffi::align_lyrics_to_audio(
            samples,
            8_000,
            vec![ffi::LyricIntervalMs {
                start_ms: 500,
                end_ms: 1500,
            }],
            2000,
            None,
        );
        assert_eq!(node.tempo_ratio, ffi.tempo_ratio);
        assert_eq!(node.offset_ms, ffi.offset_ms);
        assert_eq!(node.confidence, ffi.confidence);
        if bad_pcm {
            assert_eq!(node.confidence, 0.0);
        }
    }
}
