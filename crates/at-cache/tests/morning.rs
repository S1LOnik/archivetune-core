use at_cache::CacheStore;

#[test]
fn successful_cursor_write_preserves_value() {
    let cache = CacheStore::open_in_memory().unwrap();
    let cursor = i64::MAX as u64 + 1;
    if cache.set_peer_cursor("peer", cursor).is_ok() {
        assert_eq!(cache.get_peer_cursor("peer").unwrap(), cursor);
    }
}
