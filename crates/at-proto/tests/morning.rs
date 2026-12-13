use at_proto::parse_connect_pairing_input as parse;

#[test]
fn unrelated_action_is_not_pair() {
    assert!(parse("archivetune-connect://pairing-cancel?host=local").is_none());
}

#[test]
fn unicode_pairing_forms_agree() {
    let uri = parse("archivetune-connect://pair?host=caf%C3%A9&pin=0012").unwrap();
    assert_eq!(parse(r#"{"host":"café","pin":"0012"}"#), Some(uri));
}
