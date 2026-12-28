use at_proto::{ConnectTrack, TrackSource};
use at_sync::{ClockSync, QueueCrdt, QueueOp, schedule_handoff};

fn make_track(id: &str) -> ConnectTrack {
    ConnectTrack {
        id: id.to_string(),
        title: format!("Track {id}"),
        artist: "Artist".to_string(),
        album: None,
        thumbnail_url: None,
        duration_ms: 200_000,
        source: TrackSource::Youtube,
    }
}

#[test]
fn queue_crdt_converges_under_out_of_order_and_duplicate_delivery() {
    let mut peer_a = QueueCrdt::new("peer-a");
    let mut peer_b = QueueCrdt::new("peer-b");

    let op1 = peer_a.local_insert("item-1", None, make_track("t1"));
    let op2 = peer_a.local_insert("item-2", Some("item-1".to_string()), make_track("t2"));
    let op3 = peer_b.local_insert("item-3", None, make_track("t3"));
    let op4 = peer_a.local_move("item-1", Some("item-2".to_string()));
    let op5 = peer_b.local_remove("item-2");

    let all_ops: Vec<QueueOp> = vec![op1, op2, op3, op4, op5];

    // Peer C receives ops in reverse order + duplicates
    let mut peer_c = QueueCrdt::new("peer-c");
    let mut reversed_with_dups: Vec<QueueOp> = all_ops.iter().rev().cloned().collect();
    reversed_with_dups.extend(all_ops.iter().cloned());
    peer_c.merge(&reversed_with_dups);

    // Peer D receives ops interleaved differently
    let mut peer_d = QueueCrdt::new("peer-d");
    let interleaved = vec![
        all_ops[2].clone(),
        all_ops[0].clone(),
        all_ops[4].clone(),
        all_ops[1].clone(),
        all_ops[3].clone(),
    ];
    peer_d.merge(&interleaved);

    // Sync peers A and B with the remaining ops
    peer_a.merge(&all_ops);
    peer_b.merge(&all_ops);

    let q_a = peer_a.materialize();
    let q_b = peer_b.materialize();
    let q_c = peer_c.materialize();
    let q_d = peer_d.materialize();

    assert_eq!(q_a, q_b);
    assert_eq!(q_b, q_c);
    assert_eq!(q_c, q_d);

    let ids: Vec<&str> = q_a.iter().map(|item| item.item_id.as_str()).collect();
    // item-2 was removed; item-1 and item-3 remain in deterministic CRDT order
    assert_eq!(ids.len(), 2);
    assert!(ids.contains(&"item-1"));
    assert!(ids.contains(&"item-3"));
}

#[test]
fn queue_crdt_apply_returns_false_on_duplicate_op() {
    let mut peer = QueueCrdt::new("peer-1");
    let op = peer.local_insert("item-1", None, make_track("t1"));
    assert!(!peer.apply(op));
    assert_eq!(peer.materialize().len(), 1);
}

#[test]
fn clock_sync_estimates_offset_filtering_rtt_outliers() {
    let mut clock = ClockSync::new(8);
    // True server offset is +500 ms (server = local + 500)
    clock.record_ping_pong(1_000, 1_510, 1_512, 1_022); // RTT 20ms, offset +500
    clock.record_ping_pong(2_000, 2_505, 2_507, 2_012); // RTT 10ms, offset +500
    // High-jitter outlier
    clock.record_ping_pong(3_000, 3_900, 3_900, 3_600); // RTT 600ms

    assert_eq!(clock.best_rtt_ms(), Some(10));
    let est = clock.estimated_offset_ms();
    assert!((est - 500).abs() <= 5, "unexpected offset: {est}");
    assert_eq!(clock.local_to_server_ms(10_000), (10_000 + est) as u64);
    assert_eq!(clock.server_to_local_ms((10_000 + est) as u64), 10_000);
}

#[test]
fn scheduled_handoff_computes_target_timestamps_within_tolerance() {
    let mut sender_clock = ClockSync::default();
    sender_clock.record_ws_pong(10_000, 10_205, 10_010); // server = sender + 200ms

    let mut receiver_clock = ClockSync::default();
    receiver_clock.record_ws_pong(20_000, 19_705, 20_010); // server = receiver - 300ms

    let plan = schedule_handoff(10_000, &sender_clock, 250);
    assert_eq!(plan.target_server_time_ms, 10_450);
    // receiver local time for server 10_450 when server = receiver - 300 is 10_750
    let recv_local = plan.target_receiver_local_time_ms(&receiver_clock);
    assert_eq!(recv_local, 10_750);

    assert!(plan.within_tolerance(10_465));
    assert!(!plan.within_tolerance(10_490));
}

#[test]
fn invalid_clock_samples_never_displace_good_measurements() {
    let mut c = ClockSync::new(1);
    c.record_ws_pong(0, 15, 10);
    for times in [(10, 100, 100, 9), (0, 100, 99, 10), (0, 10, 21, 10)] {
        assert_eq!(
            c.record_ping_pong(times.0, times.1, times.2, times.3)
                .rtt_ms,
            u64::MAX
        );
        assert_eq!(c.estimated_offset_ms(), 10);
    }
    let mut snapshot = serde_json::to_value(&c).unwrap();
    snapshot["maxSamples"] = 0.into();
    let mut restored: ClockSync = serde_json::from_value(snapshot).unwrap();
    restored.record_ws_pong(10, 30, 20);
    assert_eq!(restored.sample_count(), 1);
    assert_eq!(restored.estimated_offset_ms(), 15);
}

#[test]
fn queue_snapshot_rebuilds_history_and_reads_empty_legacy_map() {
    let mut q: QueueCrdt = serde_json::from_str(r#"{"peerId":"a","lamport":0,"ops":{}}"#).unwrap();
    q.local_insert("a", None, make_track("a"));
    q.local_insert("b", Some("a".into()), make_track("b"));
    let before = q.materialize();
    q.local_move("b", Some("b".into()));
    assert_eq!(q.materialize(), before);
    let mut restored: QueueCrdt =
        serde_json::from_str(&serde_json::to_string(&q).unwrap()).unwrap();
    assert_eq!(restored.all_ops(), q.all_ops());
    assert_eq!(restored.local_remove("a").op_id().lamport, 4);
}

#[test]
fn remote_clock_cannot_exhaust_local_counter() {
    let mut q = QueueCrdt::new("a");
    for lamport in [u64::MAX, u64::MAX - 1] {
        assert!(q.apply(QueueOp::Remove {
            op_id: at_sync::OpId {
                peer_id: "b".into(),
                lamport
            },
            item_id: "x".into()
        }));
    }
    assert_eq!(q.local_remove("x").op_id().lamport, 1);
}

#[test]
fn out_of_order_clock_jumps_converge() {
    let mut a = QueueCrdt::new("a");
    let mut b = QueueCrdt::new("b");
    let mut ops = vec![a.local_insert("x", None, make_track("x"))];
    for lamport in [i64::MAX as u64, i64::MAX as u64 + 1] {
        ops.push(QueueOp::Remove {
            op_id: at_sync::OpId {
                lamport,
                peer_id: "c".into(),
            },
            item_id: if lamport == i64::MAX as u64 { "y" } else { "x" }.into(),
        });
    }
    a.merge(&ops);
    b.apply(ops[0].clone());
    b.apply(ops[2].clone());
    assert_eq!(b.materialize().len(), 1);
    b.apply(ops[1].clone());
    assert_eq!(a.lamport(), b.lamport());
    assert_eq!(a.materialize(), b.materialize());
    assert!(a.materialize().is_empty());
}

#[test]
fn restored_clock_discards_old_low_rtt_samples_outside_window() {
    let mut clock = ClockSync::new(3);
    clock.record_ws_pong(0, 1, 0);
    clock.record_ws_pong(10, 22, 14);
    clock.record_ws_pong(20, 43, 26);
    let mut snapshot = serde_json::to_value(clock).unwrap();
    snapshot["maxSamples"] = 2.into();
    let mut restored: ClockSync = serde_json::from_value(snapshot).unwrap();
    assert_eq!(restored.sample_count(), 2);
    assert_eq!(restored.estimated_offset_ms(), 10);
    restored.record_ws_pong(30, 64, 38);
    assert_eq!(restored.estimated_offset_ms(), 20);
}

#[test]
fn self_anchored_insert_keeps_existing_item_position() {
    let mut crdt = QueueCrdt::new("peer-a");
    crdt.local_insert("a", None, make_track("t1"));
    crdt.local_insert("b", Some("a".to_string()), make_track("t2"));
    crdt.local_insert("a", Some("a".to_string()), make_track("t1"));
    let ids: Vec<String> = crdt.materialize().into_iter().map(|i| i.item_id).collect();
    assert_eq!(ids, vec!["a", "b"]);
}
