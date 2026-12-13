use at_proto::{ConnectTrack, TrackSource};
use at_sync::{QueueCrdt, QueueOp};

fn queue() -> QueueCrdt {
    let mut q = QueueCrdt::new("desk");
    for id in ["b", "a"] {
        q.local_insert(
            id,
            None,
            ConnectTrack {
                id: id.into(),
                title: "歌".into(),
                artist: "artist".into(),
                album: None,
                thumbnail_url: None,
                duration_ms: 1000,
                source: TrackSource::Local,
            },
        );
    }
    q
}

#[test]
fn nonempty_snapshot_round_trip() {
    let q = queue();
    let json = serde_json::to_string(&q).unwrap();
    let restored: QueueCrdt = serde_json::from_str(&json).unwrap();
    assert_eq!(restored.all_ops(), q.all_ops());
}

#[test]
fn self_move_keeps_order() {
    let mut q = queue();
    let before = q.materialize();
    q.local_move("a", Some("a".into()));
    assert_eq!(q.materialize(), before);
}

#[test]
fn duplicate_wire_ops_are_idempotent() {
    let source = queue();
    let json = serde_json::to_string(&source.all_ops()).unwrap();
    let ops: Vec<QueueOp> = serde_json::from_str(&json).unwrap();
    let mut peer = QueueCrdt::new("phone");
    assert_eq!(peer.merge(&ops), 2);
    assert_eq!(peer.merge(&ops), 0);
    assert_eq!(peer.materialize(), source.materialize());
}
