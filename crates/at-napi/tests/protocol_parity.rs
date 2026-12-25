use archivetune_core as ffi;
use at_napi as node;

#[test]
fn positions_respect_binding_integer_widths() {
    let state = r#"{"deviceId":"p","deviceName":"P","platform":"desktop","positionMs":18446744073709551615}"#;
    assert_eq!(
        node::compute_effective_position(state.into(), 0, 0).unwrap(),
        i64::MAX
    );
    assert_eq!(
        ffi::compute_effective_position(state.into(), 0, 0).unwrap(),
        u64::MAX
    );
    for bad in ["💙", "{}", "[]"] {
        assert!(node::compute_effective_position(bad.into(), 0, 0).is_err());
        assert!(ffi::compute_effective_position(bad.into(), 0, 0).is_err());
    }
}

#[test]
fn queue_bindings_recover_after_malformed_op() {
    let n = node::QueueCrdtHandle::new("n".into());
    let f = ffi::FfiQueueCrdt::new("f".into());
    assert!(n.apply_op_json("💙".into()).is_err());
    assert!(f.apply_op_json("💙".into()).is_err());
    let op = n.local_remove("x".into()).unwrap();
    assert!(f.apply_op_json(op.clone()).unwrap());
    assert!(!f.apply_op_json(op).unwrap());
}

#[test]
fn ffi_debug_redacts_private_key() {
    let kp = ffi::generate_noise_keypair().unwrap();
    assert!(!format!("{kp:?}").contains(&kp.private_key_hex));
}
