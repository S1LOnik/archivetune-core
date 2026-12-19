use at_pair::{
    DeviceRegistry, NoiseKeypair, NoiseSession, Spake2Role, Spake2Session, confirm_mac,
    verify_confirm_mac,
};
use at_proto::DevicePlatform;

#[test]
fn spake2_matching_pin_derives_identical_key_and_verifies_confirm_mac() {
    let alice = Spake2Session::start(Spake2Role::Initiator, "739201", "desktop-1", "rpi-1");
    let bob = Spake2Session::start(Spake2Role::Responder, "739201", "desktop-1", "rpi-1");

    let alice_msg = alice.outbound_message().to_vec();
    let bob_msg = bob.outbound_message().to_vec();

    let alice_key = alice.finish(&bob_msg).expect("alice SPAKE2 finish");
    let bob_key = bob.finish(&alice_msg).expect("bob SPAKE2 finish");
    assert_eq!(alice_key, bob_key);

    let ctx = b"archivetune-pair-v2";
    let mac = confirm_mac(&alice_key, "initiator", ctx);
    assert!(verify_confirm_mac(&bob_key, "initiator", ctx, &mac).is_ok());
    assert!(verify_confirm_mac(&bob_key, "responder", ctx, &mac).is_err());
}

#[test]
fn spake2_wrong_pin_produces_mismatched_keys_and_fails_confirmation() {
    let alice = Spake2Session::start(Spake2Role::Initiator, "111111", "desktop-1", "rpi-1");
    let bob = Spake2Session::start(Spake2Role::Responder, "999999", "desktop-1", "rpi-1");

    let alice_msg = alice.outbound_message().to_vec();
    let bob_msg = bob.outbound_message().to_vec();

    let alice_key = alice.finish(&bob_msg).expect("alice SPAKE2 finish");
    let bob_key = bob.finish(&alice_msg).expect("bob SPAKE2 finish");
    assert_ne!(alice_key, bob_key);

    let mac = confirm_mac(&alice_key, "initiator", b"ctx");
    assert!(verify_confirm_mac(&bob_key, "initiator", b"ctx", &mac).is_err());
}

#[test]
fn noise_xx_handshake_and_encrypted_roundtrip() {
    let kp_init = NoiseKeypair::generate().expect("init keypair");
    let kp_resp = NoiseKeypair::generate().expect("resp keypair");

    let mut init = NoiseSession::new_initiator(&kp_init).expect("init session");
    let mut resp = NoiseSession::new_responder(&kp_resp).expect("resp session");

    let oversize = vec![0; 65536];
    assert!(init.write_message(&oversize).is_err());
    assert!(resp.read_message(&oversize).is_err());
    // -> e
    let msg1 = init.write_message(b"").expect("msg1");
    let _ = resp.read_message(&msg1).expect("read msg1");

    // <- e, ee, s, es
    let msg2 = resp.write_message(b"").expect("msg2");
    let _ = init.read_message(&msg2).expect("read msg2");

    // -> s, se
    let msg3 = init.write_message(b"").expect("msg3");
    let _ = resp.read_message(&msg3).expect("read msg3");

    assert!(init.is_handshake_finished());
    assert!(resp.is_handshake_finished());

    let mut t_init = init.into_transport().expect("init transport");
    let mut t_resp = resp.into_transport().expect("resp transport");

    assert_eq!(t_init.remote_static_key(), Some(kp_resp.public_key));
    assert_eq!(t_resp.remote_static_key(), Some(kp_init.public_key));

    assert!(t_init.encrypt(&oversize[..65520]).is_err());
    assert!(t_resp.decrypt(&[0; 15]).is_err());
    assert!(t_resp.decrypt(&oversize).is_err());
    let plaintext = b"hello encrypted connect v2 channel";
    let ct = t_init.encrypt(plaintext).expect("encrypt");
    assert_ne!(ct.as_slice(), plaintext);
    let pt = t_resp.decrypt(&ct).expect("decrypt");
    assert_eq!(pt.as_slice(), plaintext);

    // Tampered ciphertext must fail AEAD authentication
    let mut tampered = ct.clone();
    tampered[0] ^= 0xff;
    assert!(t_resp.decrypt(&tampered).is_err());
}

#[test]
fn device_registry_register_verify_revoke_and_persist() {
    let kp = NoiseKeypair::generate().expect("keypair");
    let mut reg = DeviceRegistry::new();

    let rec = reg.register_device(
        "android-pixel",
        "Pixel 8",
        DevicePlatform::Android,
        &kp.public_key,
        1_700_000_000_000,
    );
    assert!(!rec.revoked);
    assert_eq!(rec.device_id, "android-pixel");

    assert!(
        reg.verify_key("android-pixel", &kp.public_key, 1_700_000_001_000)
            .is_ok()
    );
    assert!(reg.verify_by_public_key(&kp.public_key).is_some());
    assert_eq!(reg.list_active().len(), 1);

    let json = reg.to_json().expect("serialize registry");
    let mut bad = serde_json::to_value(&reg).unwrap();
    bad["devices"]["android-pixel"]["deviceId"] = "other".into();
    assert!(serde_json::from_value::<DeviceRegistry>(bad).is_err());
    assert!(DeviceRegistry::from_json(&json.replace(&rec.public_key_hex, "bad")).is_err());
    let mut restored = DeviceRegistry::from_json(&json).expect("deserialize registry");
    assert!(
        restored
            .verify_key("android-pixel", &kp.public_key, 1_700_000_002_000)
            .is_ok()
    );

    restored
        .verify_key("android-pixel", &kp.public_key, 1)
        .unwrap();
    assert_eq!(restored.list_active()[0].last_seen_at_ms, 1_700_000_002_000);
    assert!(restored.revoke_device("android-pixel"));
    assert!(
        restored
            .verify_key("android-pixel", &kp.public_key, 1_700_000_003_000)
            .is_err()
    );
    assert!(restored.verify_by_public_key(&kp.public_key).is_none());
    assert!(restored.list_active().is_empty());
}

#[test]
fn truncated_pairing_data_and_private_key_debug() {
    let kp = NoiseKeypair::generate().unwrap();
    assert!(!format!("{kp:?}").contains(&format!("{:?}", kp.private_key)));
    for n in [0, 1, 32, 34] {
        let session = Spake2Session::start(Spake2Role::Initiator, "123456", "a", "b");
        assert!(session.finish(&vec![0; n]).is_err());
    }
    let mac = confirm_mac(&[1; 32], "a", b"context");
    assert!(verify_confirm_mac(&[1; 32], "a", b"context", &mac[..31]).is_err());
}

#[test]
fn registry_rejects_malformed_keys_even_for_revoked_devices() {
    let mut registry = DeviceRegistry::new();
    registry.register_device("a", "Phone", DevicePlatform::Android, &[1; 32], 1);
    registry.revoke_device("a");
    let mut snapshot = serde_json::to_value(registry).unwrap();
    for key in ["ab".repeat(31), "ab".repeat(33), "zz".repeat(32)] {
        snapshot["devices"]["a"]["publicKeyHex"] = key.into();
        assert!(DeviceRegistry::from_json(&snapshot.to_string()).is_err());
    }
}
