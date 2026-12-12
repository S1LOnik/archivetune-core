mod common;

use common::{build_synthetic_fmp4_flac, build_verbatim_mono_4096_frame};

#[test]
fn uniffi_exports_smoke() {
    assert_eq!(
        archivetune_core::normalize_track_title("Nightcall (Remastered)".to_string()),
        at_core::normalize_title("Nightcall (Remastered)")
    );
    let score = archivetune_core::score_track_match(
        "Nightcall".to_string(),
        "Kavinsky".to_string(),
        "Nightcall".to_string(),
        "Kavinsky".to_string(),
        Some(258_000),
        Some(258_000),
    );
    assert!(score > 0);

    let rom = archivetune_core::romanize_text("Привет".to_string());
    assert!(!rom.is_empty());

    let parsed = archivetune_core::parse_pairing_uri(
        "archivetune-connect://pair?host=192.168.1.20&port=27481&pin=654321".to_string(),
    )
    .expect("valid uri");
    assert_eq!(parsed.host, "192.168.1.20");
    assert_eq!(parsed.port, 27481);
    assert_eq!(parsed.pin, "654321");

    let merged_json = archivetune_core::merge_remote_history_json(
        r#"[{"id":"y1","title":"Song (Official Video)","artist":"Artist - Topic","durationMs":180000,"playedAtMs":100000,"source":"youtube","sourceId":"vid1"}]"#.to_string(),
        r#"[{"id":"s1","title":"Song","artist":"Artist","thumbnailUrl":"https://img","durationMs":180000,"playedAtMs":120000,"source":"spotify","sourceId":"sp1"}]"#.to_string(),
    )
    .expect("merge_remote_history_json");
    assert!(merged_json.contains("\"id\":\"s1\""));

    let stats_json = archivetune_core::aggregate_unified_stats_json(
        r#"[{"id":"l1","title":"Song","artist":"Artist","durationMs":175000,"playedAtMs":110000,"source":"local","deviceKind":"desktop","sourceId":"l1"}]"#.to_string(),
        merged_json,
        0,
        0,
    )
    .expect("aggregate_unified_stats_json");
    assert!(stats_json.contains("\"totalPlays\":1"));
    assert!(stats_json.contains("\"desktopPlays\":1"));
}

fn minimal_1x1_png() -> Vec<u8> {
    // Valid PNG header + IHDR (width=120, height=90) + minimal IEND so image parser resolves 120x90
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    out.extend_from_slice(&13u32.to_be_bytes());
    out.extend_from_slice(b"IHDR");
    out.extend_from_slice(&120u32.to_be_bytes());
    out.extend_from_slice(&90u32.to_be_bytes());
    out.extend_from_slice(&[8, 2, 0, 0, 0]);
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(b"IEND");
    out.extend_from_slice(&0u32.to_be_bytes());
    out
}

#[test]
fn uniffi_part1_remux_metadata_audit_and_spectrogram_roundtrip() {
    use std::f32::consts::PI;

    let frame_count = 16usize;
    let block = 4096usize;
    let total_samples = (frame_count * block) as u64;
    let mut frames = Vec::with_capacity(frame_count);
    for idx in 0..frame_count {
        let mut samples = vec![0i16; block];
        for (i, sample) in samples.iter_mut().enumerate() {
            let n = (idx * block + i) as f32 / 44_100.0;
            // Combine 1 kHz + 21.0 kHz full-band signal so lossless verification passes
            let val = 0.45 * (2.0 * PI * 1000.0 * n).sin() + 0.35 * (2.0 * PI * 21_000.0 * n).sin();
            *sample = (val * 30_000.0) as i16;
        }
        frames.push(build_verbatim_mono_4096_frame(idx as u64, &samples));
    }

    let dash_bytes = build_synthetic_fmp4_flac(&frames, total_samples);
    let tmp = std::env::temp_dir();
    let dash_path = tmp.join(format!("at_uniffi_smoke_input_{}.m4a", std::process::id()));
    let flac_path = tmp.join(format!(
        "at_uniffi_smoke_remuxed_{}.flac",
        std::process::id()
    ));
    std::fs::write(&dash_path, &dash_bytes).expect("write dash input");

    let remux = archivetune_core::remux_fmp4_to_flac(
        dash_path.to_string_lossy().into_owned(),
        flac_path.to_string_lossy().into_owned(),
    )
    .expect("remux fmp4 to flac");
    assert_eq!(remux.sample_rate, 44_100);
    assert_eq!(remux.channels, 1);
    assert_eq!(remux.bits_per_sample, 16);
    assert_eq!(remux.total_samples, total_samples);
    assert_eq!(remux.frame_count, frame_count as u64);
    assert!(!remux.was_already_flac);
    assert!(remux.seekpoint_count >= 1);

    let integrity =
        archivetune_core::verify_flac_integrity(flac_path.to_string_lossy().into_owned())
            .expect("verify flac integrity");
    assert!(integrity.valid);
    assert_eq!(integrity.crc_mismatches, 0);
    assert!(integrity.has_seektable);
    assert_eq!(integrity.decoded_total_samples, total_samples);

    let write_input = archivetune_core::FlacMetadataWriteInput {
        title: Some("Échos de 東京".to_string()),
        artist: Some("ArchiveTune Lab".to_string()),
        album_artist: Some("ArchiveTune Lab".to_string()),
        album: Some("Diagnostics".to_string()),
        genre: Some("Electronic".to_string()),
        track_number: Some(2),
        disc_number: Some(1),
        year: Some(2026),
        isrc: Some("USAT12600001".to_string()),
        replaygain_track_gain: Some("-6.40 dB".to_string()),
        replaygain_track_peak: Some("0.910000".to_string()),
        replaygain_album_gain: None,
        replaygain_album_peak: None,
        lufs: Some("-14.2 LUFS".to_string()),
        true_peak: Some("-0.8 dBTP".to_string()),
        synced_lyrics: Some("[00:00.10]Échos de 東京".to_string()),
        plain_lyrics: Some("Échos de 東京".to_string()),
        cover_art_bytes: Some(minimal_1x1_png()),
        cover_art_mime: Some("image/png".to_string()),
        clear_cover_art: false,
        preserve_existing_comments: false,
    };

    let written_meta = archivetune_core::write_flac_metadata(
        flac_path.to_string_lossy().into_owned(),
        write_input,
    )
    .expect("write flac metadata");
    assert_eq!(written_meta.title.as_deref(), Some("Échos de 東京"));
    assert_eq!(written_meta.isrc.as_deref(), Some("USAT12600001"));
    assert_eq!(written_meta.cover_art_width, Some(120));
    assert_eq!(written_meta.cover_art_height, Some(90));
    assert!(written_meta.has_synced_lyrics);
    assert!(written_meta.has_plain_lyrics);

    let read_back = archivetune_core::read_audio_metadata(flac_path.to_string_lossy().into_owned())
        .expect("read audio metadata");
    assert_eq!(read_back.container, "Native FLAC");
    assert_eq!(read_back.codec, "FLAC");
    assert_eq!(read_back.replaygain_track_gain.as_deref(), Some("-6.40 dB"));
    assert_eq!(read_back.integrated_lufs, Some(-14.2));
    assert_eq!(read_back.true_peak_db, Some(-0.8));
    assert_eq!(
        read_back.synced_lyrics.as_deref(),
        Some("[00:00.10]Échos de 東京")
    );
    assert_eq!(read_back.plain_lyrics.as_deref(), Some("Échos de 東京"));

    let original = std::fs::read(&flac_path).unwrap();
    assert!(matches!(
        archivetune_core::write_flac_metadata(
            flac_path.to_string_lossy().into_owned(),
            archivetune_core::FlacMetadataWriteInput {
                cover_art_bytes: Some(vec![0; at_core::audio_tags::MAX_FLAC_METADATA_BLOCK]),
                ..Default::default()
            },
        ),
        Err(archivetune_core::AtCoreError::CorruptContainer { msg }) if msg.contains("cover art")
    ));
    assert_eq!(std::fs::read(&flac_path).unwrap(), original);

    let post_tag_integrity =
        archivetune_core::verify_flac_integrity(flac_path.to_string_lossy().into_owned())
            .expect("verify flac after tag write");
    assert!(post_tag_integrity.valid);
    assert_eq!(post_tag_integrity.decoded_total_samples, total_samples);

    let audit = archivetune_core::audit_audio_file(flac_path.to_string_lossy().into_owned())
        .expect("audit remuxed flac");
    assert_eq!(audit.verdict, "TRUE_LOSSLESS");
    assert!(audit.is_true_lossless);
    assert_eq!(audit.container, "Native FLAC");

    let spec_full = archivetune_core::generate_spectrogram(
        flac_path.to_string_lossy().into_owned(),
        64,
        48,
        archivetune_core::SpectrogramRange::Full,
    )
    .expect("full spectrogram");
    assert_eq!(spec_full.pixels.len(), 64 * 48);
    assert_eq!(spec_full.min_freq_hz, 0.0);

    let spec_zoom = archivetune_core::generate_spectrogram_from_pcm(
        (0..44_100)
            .map(|i| (2.0 * PI * 18_500.0 * (i as f32 / 44_100.0)).sin() * 0.8)
            .collect(),
        44_100,
        64,
        48,
        archivetune_core::SpectrogramRange::Zoom,
    )
    .expect("zoom spectrogram");
    assert_eq!(spec_zoom.pixels.len(), 64 * 48);
    assert_eq!(spec_zoom.min_freq_hz, 10_000.0);
    assert_eq!(spec_zoom.max_freq_hz, 22_050.0);

    std::fs::write(&dash_path, &dash_bytes[..dash_bytes.len() - 1]).unwrap();
    assert!(matches!(
        archivetune_core::remux_fmp4_to_flac(
            dash_path.to_string_lossy().into_owned(),
            flac_path.to_string_lossy().into_owned(),
        ),
        Err(archivetune_core::AtCoreError::CorruptContainer { .. })
    ));
    assert!(matches!(
        archivetune_core::audit_audio_file(dash_path.to_string_lossy().into_owned()),
        Err(archivetune_core::AtCoreError::Decode { .. })
    ));
    assert_eq!(std::fs::read(&flac_path).unwrap(), original);

    let missing_path = tmp.join("does_not_exist.flac");
    let bounded = archivetune_core::audit_files_batch_bounded(
        vec![
            flac_path.to_string_lossy().into_owned(),
            dash_path.to_string_lossy().into_owned(),
            missing_path.to_string_lossy().into_owned(),
        ],
        2,
    );
    assert_eq!(bounded.requested_files, 3);
    assert_eq!(bounded.processed_files, 2);
    assert_eq!(bounded.truncated_files, 1);
    assert_eq!(bounded.applied_max_files, 2);
    assert_eq!(bounded.summary.total_tracks, 2);
    assert_eq!(bounded.summary.authentic_lossless, 1);
    assert_eq!(bounded.summary.failed_count, 1);
    assert!((bounded.summary.genuine_lossless_ratio - 0.5).abs() < 1e-12);
    assert!(bounded.summary.median_cutoff_hz.is_some());

    let re_summarized = archivetune_core::summarize_audit_results(bounded.entries.clone());
    assert_eq!(re_summarized.total_tracks, bounded.summary.total_tracks);
    assert_eq!(
        re_summarized.median_cutoff_hz,
        bounded.summary.median_cutoff_hz
    );

    let reports: Vec<_> = bounded
        .entries
        .into_iter()
        .filter_map(|entry| entry.report)
        .collect();
    let report_summary = archivetune_core::summarize_audit_reports(reports);
    assert_eq!(report_summary.total_tracks, 1);
    assert_eq!(report_summary.authentic_lossless, 1);
    assert_eq!(report_summary.failed_count, 0);

    let _ = std::fs::remove_file(&dash_path);
    let _ = std::fs::remove_file(&flac_path);
}
