use at_proto::HandoffPhase as Phase;
use at_sync::{
    OpId, QueueCrdt, QueueOp,
    handoff::{Effect, Transaction},
};

fn remote(clock: u64) -> QueueOp {
    QueueOp::Remove {
        op_id: OpId {
            lamport: clock,
            peer_id: "peer".into(),
        },
        item_id: "a".into(),
    }
}
#[test]
fn remote_clock_cannot_break_next_local_edit() {
    let mut q = QueueCrdt::new("local");
    q.apply(remote(u64::MAX));
    // A remote maximum currently panics in debug or wraps to zero in release.
    let previous = q.lamport();
    assert!(q.local_remove("b").op_id().lamport > previous);
}
#[test]
fn duplicate_remote_op_advances_clock_only_once() {
    let mut q = QueueCrdt::new("local");
    assert_eq!(q.merge(&[remote(9), remote(9)]), 1);
    assert_eq!(q.local_remove("b").op_id().lamport, 10);
}
#[test]
fn pause_before_expiry_prevents_late_resume() {
    let mut t = Transaction::prepare("tx".into(), 0, 10, 20, Some(123)).unwrap();
    assert_eq!(t.receive("tx", Phase::Ready, 1), Effect::Ready);
    assert_eq!(
        t.receive("tx", Phase::Commit, 2),
        Effect::ScheduleSwitch(10)
    );
    t.user_paused();
    assert_eq!(
        t.receive("tx", Phase::Started, 20),
        Effect::Revoke { restore_ms: None }
    );
    assert_eq!(t.disconnect(21), Effect::None);
}

#[test]
fn near_maximum_remote_clock_cannot_exhaust_later_edits() {
    let mut q = QueueCrdt::new("local");
    assert_eq!(q.merge(&[remote(u64::MAX - 1), remote(9)]), 1);
    assert_eq!(q.all_ops(), vec![remote(9)]);
    assert_eq!(q.local_remove("b").op_id().lamport, 10);
    assert_eq!(q.local_remove("c").op_id().lamport, 11);
}
