use at_proto::{PlaybackState, compute_effective_position_ms};

fn state(playing: bool) -> PlaybackState {
    serde_json::from_value(serde_json::json!({"deviceId":"a","deviceName":"🎧","platform":"desktop","isPlaying":playing,"updatedAtMs":10,"positionMs":10})).unwrap()
}

#[test]
fn positive_offset_saturates_instead_of_rewinding() {
    assert_eq!(
        compute_effective_position_ms(&state(true), u64::MAX, 1),
        u64::MAX
    );
}
#[test]
fn paused_and_negative_clock_do_not_advance() {
    assert_eq!(
        compute_effective_position_ms(&state(false), u64::MAX, 1),
        10
    );
    assert_eq!(compute_effective_position_ms(&state(true), 0, i64::MIN), 10);
}
#[test]
fn state_frame_requires_one_complete_utf8_object() {
    let mut bytes = serde_json::to_vec(&state(true)).unwrap();
    assert_eq!(
        serde_json::from_slice::<PlaybackState>(&bytes).unwrap(),
        state(true)
    );
    bytes.extend_from_slice(b"{}");
    assert!(serde_json::from_slice::<PlaybackState>(&bytes).is_err());
    bytes.truncate(bytes.len() - 2);
    let start = bytes.iter().position(|b| *b == 0xf0).unwrap();
    bytes[start] = 255;
    assert!(serde_json::from_slice::<PlaybackState>(&bytes).is_err());
}
#[test]
fn oversized_integer_is_not_a_timestamp() {
    let frame = serde_json::to_string(&state(true)).unwrap().replace(
        "\"updatedAtMs\":10",
        &format!("\"updatedAtMs\":{}", "9".repeat(1000000)),
    );
    assert!(serde_json::from_str::<PlaybackState>(&frame).is_err());
}

#[test]
fn shared_native_and_wire_versions_match_manifest() {
    let manifest: serde_json::Value =
        serde_json::from_str(include_str!("../../../core-manifest.json")).unwrap();
    assert_eq!(manifest["contractVersion"], at_proto::CORE_CONTRACT_VERSION);
    assert_eq!(
        manifest["connect"]["version"],
        at_proto::CONNECT_PROTOCOL_VERSION
    );
    assert_eq!(
        manifest["connect"]["extensionVersion"],
        at_proto::CONNECT_PROTOCOL_V2_VERSION
    );
}
