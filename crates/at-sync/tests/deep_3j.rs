use at_proto::{HandoffPhase::*, PlaybackState, WsWireMessage, clamp_volume};
use at_sync::handoff::{Effect, Transaction};
#[test]
fn maximum_lease_at_clock_ceiling() {
    let m = u64::MAX;
    let mut t = Transaction::prepare("z".into(), m - 10000, m - 1, m, Some(0)).unwrap();
    assert_eq!(t.receive("z", Ready, m - 3), Effect::Ready);
    assert_eq!(t.receive("z", Commit, m - 2), Effect::ScheduleSwitch(m - 1));
    assert_eq!(
        t.receive("old", Started, m),
        Effect::Revoke {
            restore_ms: Some(0)
        }
    );
    assert_eq!(t.tick(m), Effect::None);
}
#[test]
fn hello_version_and_surrogate_boundaries() {
    let frame = r#"{"type":"hello","protocolVersion":1,"deviceId":"q","deviceName":"\uD834\uDD1E","platform":"desktop"}"#;
    assert!(serde_json::from_str::<WsWireMessage>(frame).is_ok());
    for bad in [
        frame.replace(":1,", ":4294967296,"),
        frame.replace("\\uDD1E", ""),
        frame.replace(":1,", ":1,\"protocolVersion\":2,"),
    ] {
        assert!(serde_json::from_str::<WsWireMessage>(&bad).is_err());
    }
}
#[test]
fn empty_queue_limits() {
    let frame = r#"{"deviceId":"q","deviceName":"d","platform":"desktop","shuffle":true,"repeatMode":"one","positionMs":18446744073709551615}"#;
    let s: PlaybackState = serde_json::from_str(frame).unwrap();
    assert!(s.shuffle && s.queue.is_empty());
    assert_eq!(s.current_index, -1);
    assert_eq!(s.position_ms, u64::MAX);
    for bad in [
        frame.replace("one", "ONE"),
        frame.replace("true", "1"),
        frame.replace("615}", "616}"),
        frame.replace("615}", "615,\"volume\":NaN}"),
    ] {
        assert!(serde_json::from_str::<PlaybackState>(&bad).is_err());
    }
    assert_eq!(clamp_volume(f32::NAN), 1.);
}
