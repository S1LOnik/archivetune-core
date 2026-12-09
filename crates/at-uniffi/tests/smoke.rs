#[test]
fn uniffi_exports_smoke() {
    assert_eq!(
        at_uniffi::normalize_track_title("Nightcall (Remastered)".to_string()),
        at_core::normalize_title("Nightcall (Remastered)")
    );
    let score = at_uniffi::score_track_match(
        "Nightcall".to_string(),
        "Kavinsky".to_string(),
        "Nightcall".to_string(),
        "Kavinsky".to_string(),
        Some(258_000),
        Some(258_000),
    );
    assert!(score > 0);

    let rom = at_uniffi::romanize_text("Привет".to_string());
    assert!(!rom.is_empty());

    let parsed = at_uniffi::parse_pairing_uri(
        "archivetune-connect://pair?host=192.168.1.20&port=27481&pin=654321".to_string(),
    )
    .expect("valid uri");
    assert_eq!(parsed.host, "192.168.1.20");
    assert_eq!(parsed.port, 27481);
    assert_eq!(parsed.pin, "654321");
}
