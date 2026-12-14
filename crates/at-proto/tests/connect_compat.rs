use at_proto::{
    CONNECT_BEACON_PORT, CONNECT_DEFAULT_PORT, CONNECT_PROTOCOL_V2_VERSION,
    CONNECT_PROTOCOL_VERSION, CacheObjectMeta, Capabilities, ClipSyncMessage, ConnectDeviceInfo,
    ConnectInfoResponse, ConnectStatsEvent, ConnectStatsSongMeta, ConnectTrack, DevicePlatform,
    Endpoint, EndpointKind, PairRequest, PairResponse, PlaybackState, RemoteAction, RepeatMode,
    ScheduledHandoffMessage, TrackSource, WsErrorCode, WsTransferPayload, WsWireMessage,
    compute_effective_position_ms, export_json_schema, export_typescript_types, ipv4_to_broadcast,
    parse_connect_pairing_input, rank_endpoints,
};
use serde_json::json;

fn sample_track() -> ConnectTrack {
    ConnectTrack {
        id: "trk-1".to_string(),
        title: "Nightcall".to_string(),
        artist: "Kavinsky".to_string(),
        album: Some("OutRun".to_string()),
        thumbnail_url: None,
        duration_ms: 258_000,
        source: TrackSource::Youtube,
    }
}

fn sample_state(is_playing: bool, position_ms: u64, updated_at_ms: u64) -> PlaybackState {
    PlaybackState {
        offline_ready_minutes: Some(45),
        device_id: "desktop-1".to_string(),
        device_name: "ArchiveTune Linux".to_string(),
        platform: DevicePlatform::Desktop,
        is_active: true,
        current_track: Some(sample_track()),
        position_ms,
        updated_at_ms,
        is_playing,
        queue: vec![sample_track()],
        current_index: 0,
        volume: 0.85,
        repeat_mode: RepeatMode::Off,
        shuffle: false,
    }
}

#[test]
fn constants_match_connect_v1_and_v2() {
    assert_eq!(CONNECT_DEFAULT_PORT, 27481);
    assert_eq!(CONNECT_BEACON_PORT, 27482);
    assert_eq!(CONNECT_PROTOCOL_VERSION, 1);
    assert_eq!(CONNECT_PROTOCOL_V2_VERSION, 2);
}

#[test]
fn deserializes_v1_hello_without_state_matching_connect_protocol_test_mjs() {
    let raw = r#"{
        "type": "hello",
        "protocolVersion": 1,
        "deviceId": "android-pixel",
        "deviceName": "Pixel 8",
        "platform": "android"
    }"#;
    let msg: WsWireMessage = serde_json::from_str(raw).expect("hello without state should parse");
    match msg {
        WsWireMessage::Hello {
            protocol_version,
            device_id,
            device_name,
            platform,
            state,
        } => {
            assert_eq!(protocol_version, 1);
            assert_eq!(device_id, "android-pixel");
            assert_eq!(device_name, "Pixel 8");
            assert_eq!(platform, DevicePlatform::Android);
            assert!(state.is_none());
        }
        other => panic!("unexpected variant: {other:?}"),
    }
}

#[test]
fn wire_messages_roundtrip_with_expected_camel_and_snake_case_tags() {
    let state = sample_state(true, 12_345, 1_700_000_000_000);
    let transfer = WsTransferPayload {
        content_hash: None,
        transfer_id: "tx-42".to_string(),
        from_device_id: "desktop-1".to_string(),
        target_device_id: "android-1".to_string(),
        snapshot: Some(state.clone()),
        play_immediately: true,
    };

    let msgs = vec![
        WsWireMessage::StateUpdate {
            state: state.clone(),
        },
        WsWireMessage::DevicesUpdate {
            active_device_id: Some("desktop-1".to_string()),
            devices: vec![ConnectDeviceInfo {
                device_id: "desktop-1".to_string(),
                device_name: "ArchiveTune Linux".to_string(),
                platform: DevicePlatform::Desktop,
                is_online: true,
                is_active: true,
                last_seen_at_ms: 1_700_000_000_000,
            }],
        },
        WsWireMessage::Command {
            command_id: "cmd-1".to_string(),
            from_device_id: "android-1".to_string(),
            target_device_id: "desktop-1".to_string(),
            action: RemoteAction::Seek,
            value: Some(json!(45_000)),
            track: None,
        },
        WsWireMessage::TransferRequest(transfer.clone()),
        WsWireMessage::HandoffToDevice(transfer),
        WsWireMessage::PauseForHandoff {
            transfer_id: "tx-42".to_string(),
            new_active_device_id: "android-1".to_string(),
        },
        WsWireMessage::AssumePlayback {
            transfer_id: "tx-42".to_string(),
            source_device_id: "desktop-1".to_string(),
            snapshot: state,
            play_immediately: true,
        },
        WsWireMessage::Error {
            code: WsErrorCode::DeviceOffline,
            message: "Target device is offline".to_string(),
            ref_id: Some("cmd-1".to_string()),
        },
    ];

    for msg in msgs {
        let encoded = serde_json::to_string(&msg).expect("serialize");
        let decoded: WsWireMessage = serde_json::from_str(&encoded).expect("deserialize");
        assert_eq!(msg, decoded);
    }

    let err_json = serde_json::to_value(WsWireMessage::Error {
        code: WsErrorCode::DeviceOffline,
        message: "offline".to_string(),
        ref_id: None,
    })
    .unwrap();
    assert_eq!(err_json["type"], "error");
    assert_eq!(err_json["code"], "DEVICE_OFFLINE");
}

#[test]
fn http_info_pair_and_stats_payloads_roundtrip() {
    let info = ConnectInfoResponse {
        protocol_version: 1,
        device_id: "srv-1".to_string(),
        device_name: "RPi Hub".to_string(),
        platform: DevicePlatform::Rpi,
        port: CONNECT_DEFAULT_PORT,
        auto_trust_local_network: false,
        requires_pin: true,
    };
    let pair_req = PairRequest {
        pin: Some("482910".to_string()),
        device_id: "cli-1".to_string(),
        device_name: "Desktop".to_string(),
        platform: DevicePlatform::Desktop,
    };
    let pair_resp = PairResponse {
        auth_token: "tok-abc".to_string(),
        server_device_id: "srv-1".to_string(),
        server_device_name: "RPi Hub".to_string(),
        protocol_version: 1,
    };
    let stat = ConnectStatsEvent {
        event_uuid: "ev-1".to_string(),
        source_device_id: "cli-1".to_string(),
        song_id: "song-1".to_string(),
        timestamp_ms: 1_700_000_001_000,
        play_time_ms: 180_000,
        updated_at_ms: 1_700_000_181_000,
        song_meta: ConnectStatsSongMeta {
            title: "Resonance".to_string(),
            artist: "HOME".to_string(),
            album: Some("Odyssey".to_string()),
            thumbnail_url: None,
            duration_ms: 212_000,
            source: TrackSource::Youtube,
        },
    };

    assert_eq!(
        serde_json::from_str::<ConnectInfoResponse>(&serde_json::to_string(&info).unwrap())
            .unwrap(),
        info
    );
    assert_eq!(
        serde_json::from_str::<PairRequest>(&serde_json::to_string(&pair_req).unwrap()).unwrap(),
        pair_req
    );
    assert_eq!(
        serde_json::from_str::<PairResponse>(&serde_json::to_string(&pair_resp).unwrap()).unwrap(),
        pair_resp
    );
    assert_eq!(
        serde_json::from_str::<ConnectStatsEvent>(&serde_json::to_string(&stat).unwrap()).unwrap(),
        stat
    );
}

#[test]
fn ipv4_to_broadcast_matches_connect_protocol_test_mjs_vectors() {
    assert_eq!(
        ipv4_to_broadcast("192.168.1.42", "255.255.255.0").as_deref(),
        Some("192.168.1.255")
    );
    assert_eq!(
        ipv4_to_broadcast("100.64.12.5", "255.192.0.0").as_deref(),
        Some("100.127.255.255")
    );
    assert_eq!(
        ipv4_to_broadcast("10.0.5.10", "255.255.0.0").as_deref(),
        Some("10.0.255.255")
    );
    assert_eq!(ipv4_to_broadcast("not-an-ip", "255.255.255.0"), None);
}

#[test]
fn parse_connect_pairing_input_handles_uri_and_json() {
    let parsed_uri = parse_connect_pairing_input(
        "archivetune-connect://pair?host=192.168.1.10&port=27481&pin=123456",
    )
    .expect("valid archivetune-connect:// URI");
    assert_eq!(parsed_uri.host, "192.168.1.10");
    assert_eq!(parsed_uri.port, 27481);
    assert_eq!(parsed_uri.pin, "123456");

    let parsed_json =
        parse_connect_pairing_input(r#"{"host":"100.64.0.9","port":27481,"pin":"654321"}"#)
            .expect("valid JSON pairing input");
    assert_eq!(parsed_json.host, "100.64.0.9");
    assert_eq!(parsed_json.port, 27481);
    assert_eq!(parsed_json.pin, "654321");

    assert!(parse_connect_pairing_input("").is_none());
}

#[test]
fn compute_effective_position_advances_only_when_playing() {
    let playing = sample_state(true, 10_000, 50_000);
    // now_local_ms = 55_000, offset = 1_000 => server_now = 56_000 => elapsed = 6_000 => 16_000
    assert_eq!(
        compute_effective_position_ms(&playing, 55_000, 1_000),
        16_000
    );

    let paused = sample_state(false, 10_000, 50_000);
    assert_eq!(
        compute_effective_position_ms(&paused, 55_000, 1_000),
        10_000
    );
}

#[test]
fn connect_v2_capabilities_endpoint_ranking_and_messages() {
    let caps = Capabilities::full_v2();
    assert!(caps.audio_handoff && caps.queue_crdt && caps.cache_transfer && caps.noise_transport);

    let endpoints = vec![
        Endpoint {
            url: "https://relay.example.com".to_string(),
            host: "relay.example.com".to_string(),
            port: 443,
            kind: EndpointKind::Relay,
            iface: None,
            priority: 100,
            latency_ms: Some(45),
        },
        Endpoint {
            url: "http://100.80.1.2:27481".to_string(),
            host: "100.80.1.2".to_string(),
            port: 27481,
            kind: EndpointKind::Tailscale,
            iface: Some("tailscale0".to_string()),
            priority: 20,
            latency_ms: Some(12),
        },
        Endpoint {
            url: "http://172.17.0.1:27481".to_string(),
            host: "172.17.0.1".to_string(),
            port: 27481,
            kind: EndpointKind::Lan,
            iface: Some("docker0".to_string()),
            priority: 10,
            latency_ms: Some(1),
        },
        Endpoint {
            url: "http://192.168.1.50:27481".to_string(),
            host: "192.168.1.50".to_string(),
            port: 27481,
            kind: EndpointKind::Lan,
            iface: Some("wlan0".to_string()),
            priority: 10,
            latency_ms: Some(3),
        },
        Endpoint {
            url: "http://127.0.0.1:27481".to_string(),
            host: "127.0.0.1".to_string(),
            port: 27481,
            kind: EndpointKind::UsbAdb,
            iface: Some("lo".to_string()),
            priority: 1,
            latency_ms: Some(2),
        },
    ];

    let ranked = rank_endpoints(&endpoints);
    let kinds: Vec<EndpointKind> = ranked.iter().map(|e| e.kind).collect();
    assert_eq!(
        kinds,
        vec![
            EndpointKind::UsbAdb,
            EndpointKind::Lan, // wlan0
            EndpointKind::Lan, // docker0
            EndpointKind::Tailscale,
            EndpointKind::Relay,
        ]
    );
    assert_eq!(ranked[1].host, "192.168.1.50");
    assert_eq!(ranked[2].host, "172.17.0.1");

    let clip = WsWireMessage::ClipSync(ClipSyncMessage {
        clip_id: "clip-1".to_string(),
        text: "https://music.youtube.com/watch?v=123".to_string(),
        mime_type: "text/plain".to_string(),
        source_device_id: "desktop-1".to_string(),
        created_at_ms: 1_700_000_000_000,
        ttl_ms: Some(30_000),
    });
    let sched = WsWireMessage::ScheduledHandoff(ScheduledHandoffMessage {
        transfer_id: "tx-sched-1".to_string(),
        source_device_id: "desktop-1".to_string(),
        target_device_id: "rpi-1".to_string(),
        target_server_time_ms: 1_700_000_001_000,
        snapshot: sample_state(true, 20_000, 1_700_000_000_500),
        play_immediately: true,
    });
    let cache_meta = CacheObjectMeta {
        atid: "yt:dQw4w9WgXcQ".to_string(),
        track_id: "dQw4w9WgXcQ".to_string(),
        source: TrackSource::Youtube,
        mime_type: "audio/mp4".to_string(),
        size_bytes: 4_194_304,
        sha256: "deadbeef".to_string(),
        sample_rate_hz: Some(48_000),
        bitrate_kbps: Some(256),
    };

    assert_eq!(
        serde_json::from_str::<WsWireMessage>(&serde_json::to_string(&clip).unwrap()).unwrap(),
        clip
    );
    assert_eq!(
        serde_json::from_str::<WsWireMessage>(&serde_json::to_string(&sched).unwrap()).unwrap(),
        sched
    );
    assert_eq!(
        serde_json::from_str::<CacheObjectMeta>(&serde_json::to_string(&cache_meta).unwrap())
            .unwrap(),
        cache_meta
    );
}

#[test]
fn exports_typescript_types_and_json_schema() {
    let ts = export_typescript_types();
    assert!(ts.contains("export interface ConnectInfoV2Response"));
    assert!(ts.contains("export interface Capabilities"));
    assert!(ts.contains("export interface ClipSyncMessage"));
    assert!(ts.contains("export interface CacheObjectMeta"));

    let schema = export_json_schema();
    assert!(schema.is_object());
    assert!(schema.get("definitions").is_some() && schema.get("$schema").is_some());
}

#[test]
fn pairing_rejects_ambiguous_or_corrupt_fields() {
    for suffix in [
        "pairing?host=ok",
        "pair?host=ok&H%6fst=other",
        "pair?host=%FF",
        "pair?host=%",
        "pair?host=%💙",
        "pair?host=%00",
        "pair?host=%+1",
    ] {
        assert!(
            parse_connect_pairing_input(&format!("archivetune-connect://{suffix}")).is_none(),
            "{suffix}"
        );
    }
    assert_eq!(
        parse_connect_pairing_input("archivetune-connect://pair?host=%E6%9D%B1")
            .unwrap()
            .host,
        "東"
    );
}

#[test]
fn legacy_stats_and_info_default_missing_extensions() {
    let stats: at_proto::DesktopStatsFile =
        serde_json::from_value(json!({"schemaVersion":1,"deviceId":"p","events":[]})).unwrap();
    assert!(stats.peer_cursors.is_empty());
    let info:at_proto::ConnectInfoV2Response=serde_json::from_value(json!({"protocolVersion":1,"deviceId":"p","deviceName":"P","platform":"desktop","port":8765,"autoTrustLocalNetwork":false,"requiresPin":true})).unwrap();
    assert_eq!(info.capabilities, Capabilities::default());
}

#[test]
fn sender_clock_saturates_before_elapsed_time() {
    let state = sample_state(true, 10, u64::MAX - 100);
    assert_eq!(compute_effective_position_ms(&state, u64::MAX, 50), 110);
    assert_eq!(compute_effective_position_ms(&state, 0, i64::MIN), 10);
}
