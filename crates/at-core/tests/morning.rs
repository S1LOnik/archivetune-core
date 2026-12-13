use at_core::lyrics_export_lrc::{lrc_to_srt, parse_srt_timestamp_ms};
use at_core::lyrics_parser::{has_true_word_sync, parse_enhanced_lrc_stamp_ms as stamp};

#[test]
fn malformed_unicode_fraction_is_rejected() {
    assert_eq!(stamp("<00:01.12🎵>"), None);
}

#[test]
fn export_skips_broken_unicode_tag() {
    assert_eq!(lrc_to_srt("[00:01.12🎵]bad", 2000), "");
}

#[test]
fn repeated_chorus_exports_both_cues() {
    let output = lrc_to_srt("[00:01.00][00:04.00]歌", 2000);
    assert_eq!(output.matches("歌").count(), 2, "{output}");
}

#[test]
fn reject_extra_timestamp_field() {
    assert_eq!(stamp("<00:01.20.30>"), None);
}

#[test]
fn reject_unrepresentable_subtitle_time() {
    assert_eq!(
        parse_srt_timestamp_ms("9223372036854775807:00:00,000"),
        None
    );
}

#[test]
fn reversed_word_is_not_true_sync() {
    assert!(!has_true_word_sync(&[1., 2.], &[1.5, 1.9]));
}

#[test]
fn valid_centiseconds() {
    assert_eq!(stamp("<01:02.03>"), Some(62030));
}
