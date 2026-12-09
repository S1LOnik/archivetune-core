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
