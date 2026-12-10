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

fn flac_crc8(data: &[u8]) -> u8 {
    let mut crc = 0u8;
    for &byte in data {
        crc ^= byte;
        for _ in 0..8 {
            crc = if crc & 0x80 != 0 {
                (crc << 1) ^ 0x07
            } else {
                crc << 1
            };
        }
    }
    crc
}

fn flac_crc16(data: &[u8]) -> u16 {
    let mut crc = 0u16;
    for &byte in data {
        crc ^= (byte as u16) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x8005
            } else {
                crc << 1
            };
        }
    }
    crc
}

fn encode_utf8_be_num(val: u64) -> Vec<u8> {
    if val < 0x80 {
        vec![val as u8]
    } else if val < 0x800 {
        vec![0xC0 | ((val >> 6) as u8), 0x80 | ((val & 0x3F) as u8)]
    } else {
        vec![
            0xE0 | ((val >> 12) as u8),
            0x80 | (((val >> 6) & 0x3F) as u8),
            0x80 | ((val & 0x3F) as u8),
        ]
    }
}

fn build_verbatim_mono_4096_frame(frame_index: u64, samples: &[i16]) -> Vec<u8> {
    assert_eq!(samples.len(), 4096);
    let mut frame = Vec::with_capacity(16 + samples.len() * 2);
    // Sync code 0xFFF8 (fixed blocksize)
    frame.push(0xFF);
    frame.push(0xF8);
    // blocksize code 0b1100 (4096 samples) + sample rate 0b1001 (44100 Hz)
    frame.push(0xC9);
    // channel assignment 0b0000 (1ch mono) + sample size 0b100 (16-bit) + reserved 0
    frame.push(0x08);
    frame.extend_from_slice(&encode_utf8_be_num(frame_index));
    frame.push(flac_crc8(&frame));
    // Subframe header: 0 (pad) + 000001 (VERBATIM) + 0 (no wasted bits) = 0x02
    frame.push(0x02);
    for &s in samples {
        frame.extend_from_slice(&s.to_be_bytes());
    }
    let crc16 = flac_crc16(&frame);
    frame.extend_from_slice(&crc16.to_be_bytes());
    frame
}

fn mp4_box(fourcc: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let size = (8 + payload.len()) as u32;
    let mut out = Vec::with_capacity(size as usize);
    out.extend_from_slice(&size.to_be_bytes());
    out.extend_from_slice(fourcc);
    out.extend_from_slice(payload);
    out
}

fn mp4_full_box(fourcc: &[u8; 4], version: u8, flags: u32, payload: &[u8]) -> Vec<u8> {
    let mut full = Vec::with_capacity(4 + payload.len());
    full.push(version);
    full.push(((flags >> 16) & 0xFF) as u8);
    full.push(((flags >> 8) & 0xFF) as u8);
    full.push((flags & 0xFF) as u8);
    full.extend_from_slice(payload);
    mp4_box(fourcc, &full)
}

fn build_synthetic_fmp4_flac(frames: &[Vec<u8>], total_samples: u64) -> Vec<u8> {
    let mut streaminfo = [0u8; 34];
    streaminfo[0..2].copy_from_slice(&4096u16.to_be_bytes());
    streaminfo[2..4].copy_from_slice(&4096u16.to_be_bytes());
    let sr = 44_100u32;
    let packed: u64 = ((sr as u64) << 44) | ((15u64) << 36) | (total_samples & 0xF_FFFF_FFFF);
    streaminfo[10..18].copy_from_slice(&packed.to_be_bytes());

    let mut dfla_payload = vec![0u8; 4];
    dfla_payload.push(0x80);
    dfla_payload.extend_from_slice(&34u32.to_be_bytes()[1..4]);
    dfla_payload.extend_from_slice(&streaminfo);
    let dfla = mp4_box(b"dfla", &dfla_payload);

    let mut flac_entry = Vec::new();
    flac_entry.extend_from_slice(&[0u8; 6]);
    flac_entry.extend_from_slice(&1u16.to_be_bytes());
    flac_entry.extend_from_slice(&[0u8; 8]);
    flac_entry.extend_from_slice(&1u16.to_be_bytes());
    flac_entry.extend_from_slice(&16u16.to_be_bytes());
    flac_entry.extend_from_slice(&[0u8; 4]);
    flac_entry.extend_from_slice(&(sr << 16).to_be_bytes());
    flac_entry.extend_from_slice(&dfla);
    let flac_box = mp4_box(b"fLaC", &flac_entry);

    let mut stsd_payload = Vec::new();
    stsd_payload.extend_from_slice(&1u32.to_be_bytes());
    stsd_payload.extend_from_slice(&flac_box);
    let stsd = mp4_full_box(b"stsd", 0, 0, &stsd_payload);
    let stbl = mp4_box(b"stbl", &stsd);
    let minf = mp4_box(b"minf", &stbl);
    let mdhd = mp4_full_box(b"mdhd", 0, 0, &[0u8; 12]);
    let mut mdia_payload = Vec::new();
    mdia_payload.extend_from_slice(&mdhd);
    mdia_payload.extend_from_slice(&minf);
    let mdia = mp4_box(b"mdia", &mdia_payload);
    let mut tkhd_body = [0u8; 72];
    tkhd_body[8..12].copy_from_slice(&1u32.to_be_bytes());
    let tkhd = mp4_full_box(b"tkhd", 0, 0x03, &tkhd_body);
    let mut trak_payload = Vec::new();
    trak_payload.extend_from_slice(&tkhd);
    trak_payload.extend_from_slice(&mdia);
    let trak = mp4_box(b"trak", &trak_payload);
    let moov = mp4_box(b"moov", &trak);

    let tfhd = mp4_full_box(b"tfhd", 0, 0x02_0000, &1u32.to_be_bytes());
    let mut trun_payload = Vec::new();
    trun_payload.extend_from_slice(&(frames.len() as u32).to_be_bytes());
    for f in frames {
        trun_payload.extend_from_slice(&(f.len() as u32).to_be_bytes());
    }
    let trun = mp4_full_box(b"trun", 0, 0x0200, &trun_payload);
    let mut traf_payload = Vec::new();
    traf_payload.extend_from_slice(&tfhd);
    traf_payload.extend_from_slice(&trun);
    let traf = mp4_box(b"traf", &traf_payload);
    let moof = mp4_box(b"moof", &traf);

    let mut mdat_payload = Vec::new();
    for f in frames {
        mdat_payload.extend_from_slice(f);
    }
    let mdat = mp4_box(b"mdat", &mdat_payload);

    let mut ftyp_payload = Vec::new();
    ftyp_payload.extend_from_slice(b"dash");
    ftyp_payload.extend_from_slice(&0u32.to_be_bytes());
    ftyp_payload.extend_from_slice(b"iso6mp41");
    let ftyp = mp4_box(b"ftyp", &ftyp_payload);

    let mut out = Vec::new();
    out.extend_from_slice(&ftyp);
    out.extend_from_slice(&moov);
    out.extend_from_slice(&moof);
    out.extend_from_slice(&mdat);
    out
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
    let dash_path = tmp.join("at_uniffi_smoke_input.m4a");
    let flac_path = tmp.join("at_uniffi_smoke_remuxed.flac");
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
        title: Some("Signal Test".to_string()),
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
        synced_lyrics: Some("[00:00.10] High frequency sweep".to_string()),
        plain_lyrics: Some("High frequency sweep".to_string()),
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
    assert_eq!(written_meta.title.as_deref(), Some("Signal Test"));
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

    let _ = std::fs::remove_file(&dash_path);
    let _ = std::fs::remove_file(&flac_path);
}
