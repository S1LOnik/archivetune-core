#[test]
fn uniffi_exports_smoke() {
    assert_eq!(
        archivetune_core::normalize_track_title("Nightcall (Remastered)".to_string()),
        at_core::normalize_title("Nightcall (Remastered)")
    );
    let score = archivetune_core::score_track_match(
        "Nightcall".to_string(),
        "Kavinsky".to_string(),
        "Nightcall".to_string(),
        "Kavinsky".to_string(),
        Some(258_000),
        Some(258_000),
    );
    assert!(score > 0);

    let rom = archivetune_core::romanize_text("Привет".to_string());
    assert!(!rom.is_empty());

    let parsed = archivetune_core::parse_pairing_uri(
        "archivetune-connect://pair?host=192.168.1.20&port=27481&pin=654321".to_string(),
    )
    .expect("valid uri");
    assert_eq!(parsed.host, "192.168.1.20");
    assert_eq!(parsed.port, 27481);
    assert_eq!(parsed.pin, "654321");

    let merged_json = archivetune_core::merge_remote_history_json(
        r#"[{"id":"y1","title":"Song (Official Video)","artist":"Artist - Topic","durationMs":180000,"playedAtMs":100000,"source":"youtube","sourceId":"vid1"}]"#.to_string(),
        r#"[{"id":"s1","title":"Song","artist":"Artist","thumbnailUrl":"https://img","durationMs":180000,"playedAtMs":120000,"source":"spotify","sourceId":"sp1"}]"#.to_string(),
    )
    .expect("merge_remote_history_json");
    assert!(merged_json.contains("\"id\":\"s1\""));

    let stats_json = archivetune_core::aggregate_unified_stats_json(
        r#"[{"id":"l1","title":"Song","artist":"Artist","durationMs":175000,"playedAtMs":110000,"source":"local","deviceKind":"desktop","sourceId":"l1"}]"#.to_string(),
        merged_json,
        0,
        0,
    )
    .expect("aggregate_unified_stats_json");
    assert!(stats_json.contains("\"totalPlays\":1"));
    assert!(stats_json.contains("\"desktopPlays\":1"));
}
