use at_core::{
    cache_crypto::base64_decode, cue_pls_parser::parse_cue_timestamp_ms, http_range_sync::*,
    lyrics_parser::*, planner::plan_automix, track_matching::duration_matches,
};

#[test]
fn unicode_lyrics_preserve_boundaries() {
    assert_eq!(
        normalize_lyrics_text("```lrc\r\n你\r\n好\r\n```"),
        "你\r\n好"
    );
    assert_eq!(parse_enhanced_lrc_stamp_ms("<00:01.💙>"), None);
    assert_eq!(parse_enhanced_lrc_stamp_ms("<00:01.1234>"), Some(1123));
    assert_eq!(parse_qrc("[0,100]甲：你好(0,100)")[0].text, "你好");
}

#[test]
fn extreme_media_timestamps() {
    assert_eq!(parse_cue_timestamp_ms("9223372036854775807:00:00"), None);
    assert_eq!(
        parse_enhanced_lrc_stamp_ms("<9223372036854775807:00>"),
        None
    );
    assert!(!duration_matches(Some(i64::MAX), Some(i64::MIN)));
    let line = "[9223372036854775807,100]字(9223372036854775807,100)";
    assert!(parse_qrc(line).is_empty());
    assert!(at_core::qrc_parser::parse_qrc(line).is_empty());
    let p = plan_automix(None, None, i64::MAX, i64::MIN, 0, i64::MAX, i64::MIN, false);
    assert_eq!(p.transition_end_ms, i64::MAX);
    let p = plan_automix(None, None, i64::MIN, 0, 0, i64::MIN, 0, false);
    assert_eq!(p.transition_start_ms, 0);
}

#[test]
fn invalid_ranges_and_oversized_plans() {
    let bad = ByteRangeChunk { start: 10, end: 9 };
    assert_eq!(bad.len_bytes(), 0);
    assert!(merge_byte_ranges(vec![bad]).is_empty());
    assert_eq!(parse_content_range("ByTeS 0-1/2").unwrap().end, 1);
    assert!(plan_byte_range_chunks(0, u64::MAX, 1).is_empty());
    assert_eq!(
        plan_byte_range_chunks(u64::MAX - 5, u64::MAX, 4096)[0].len_bytes(),
        5
    );
    assert_eq!(retry_backoff_ms(1, 100, 0, 1), 0);
    assert_eq!(
        select_cache_evictions(
            &[u64::MAX, 2, 3],
            &[0, 1, 2],
            &[true, false, false],
            u64::MAX
        ),
        vec![1, 2]
    );
}

#[test]
fn malformed_base64_is_not_silently_truncated() {
    for input in ["A", "AA=", "AB==", "AA==AA==", "A===", "Zm9="] {
        assert!(base64_decode(input).is_err(), "{input}");
    }
    assert_eq!(base64_decode("Zg==").unwrap(), b"f");
    assert_eq!(base64_decode("Zg").unwrap(), b"f");
}

#[test]
fn cue_last_representable_frame_before_addition_overflows() {
    let minutes = i64::MAX / 60_000;
    // The final minute has room for 55,807 ms. Frames run at 75 Hz.
    assert_eq!(
        parse_cue_timestamp_ms(&format!("{minutes}:55:60")),
        Some(i64::MAX - 7)
    );
    assert_eq!(parse_cue_timestamp_ms(&format!("{minutes}:55:61")), None);
}
