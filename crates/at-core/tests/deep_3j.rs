use at_core::{lyrics_parser::*, track_matching::duration_matches};
#[test]
fn extreme_duration_is_no_match() {
    // Signed subtraction currently panics or wraps into a one millisecond difference.
    assert!(!duration_matches(Some(i64::MAX), Some(i64::MIN)));
}
#[test]
fn lead_crosses_max_without_rewinding() {
    // The lead currently overflows instead of advancing to the last cue.
    let m = i64::MAX;
    assert_eq!(find_current_line_index(&[m - 10, m], &[], m - 1, 2), 1);
}
#[test]
fn long_line_remains_active() {
    // End time currently overflows and loses duration precedence.
    assert_eq!(find_current_line_index(&[1, 10], &[i64::MAX], 9, 2), 0);
}
#[test]
fn fractional_stamp_validates_suffix() {
    assert_eq!(parse_enhanced_lrc_stamp_ms("<01:02.3456>"), Some(62345));
    assert_eq!(parse_enhanced_lrc_stamp_ms("<01:02.345６>"), None);
    assert!(duration_matches(Some(i64::MAX), Some(i64::MAX - 1)));
}
