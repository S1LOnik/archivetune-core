use at_cache::{CacheObjectRecord, CacheStore};
use at_proto::{ConnectStatsEvent, ConnectStatsSongMeta, TrackSource};

fn make_event(
    event_id: &str,
    play_time_ms: u64,
    updated_at_ms: u64,
    device_id: &str,
) -> ConnectStatsEvent {
    ConnectStatsEvent {
        event_uuid: event_id.to_string(),
        source_device_id: device_id.to_string(),
        song_id: "song-1".to_string(),
        timestamp_ms: 1_700_000_000_000,
        play_time_ms,
        updated_at_ms,
        song_meta: ConnectStatsSongMeta {
            title: "Midnight City".to_string(),
            artist: "M83".to_string(),
            album: Some("Hurry Up, We're Dreaming".to_string()),
            thumbnail_url: None,
            duration_ms: 243_000,
            source: TrackSource::Youtube,
        },
    }
}

#[test]
fn merge_stats_events_is_idempotent_and_respects_lww() {
    let mut store = CacheStore::open_in_memory().expect("in-memory sqlite");

    let ev1 = make_event("ev-1", 60_000, 1_000, "desktop-1");
    let r1 = store
        .merge_stats_events(std::slice::from_ref(&ev1))
        .expect("first merge");
    assert_eq!(r1.accepted_count, 1);
    assert_eq!(r1.updated_count, 0);
    assert_eq!(r1.skipped_count, 0);
    assert_eq!(r1.total_unified_events, 1);

    // Re-applying exact same event is idempotent
    let r2 = store.merge_stats_events(&[ev1]).expect("duplicate merge");
    assert_eq!(r2.accepted_count, 0);
    assert_eq!(r2.updated_count, 0);
    assert_eq!(r2.skipped_count, 1);

    // Stale update is skipped
    let stale = make_event("ev-1", 90_000, 900, "android-1");
    let r3 = store.merge_stats_events(&[stale]).expect("stale merge");
    assert_eq!(r3.skipped_count, 1);

    // Newer update wins
    let newer = make_event("ev-1", 120_000, 2_000, "android-1");
    let r4 = store.merge_stats_events(&[newer]).expect("newer merge");
    assert_eq!(r4.updated_count, 1);

    let totals = store.stats_totals().expect("totals");
    assert_eq!(totals.total_events, 1);
    assert_eq!(totals.total_play_time_ms, 120_000);

    let fetched = store.events_since(0, 10).expect("events_since");
    assert_eq!(fetched.len(), 1);
    assert_eq!(fetched[0].play_time_ms, 120_000);
}

#[test]
fn peer_cursors_and_lru_eviction_respect_pinned_objects() {
    let mut store = CacheStore::open_in_memory().expect("in-memory sqlite");

    store
        .set_peer_cursor("rpi-1", 1_700_000_123_000)
        .expect("set cursor");
    assert_eq!(
        store.get_peer_cursor("rpi-1").expect("get cursor"),
        1_700_000_123_000
    );
    assert_eq!(store.get_peer_cursor("unknown").expect("missing cursor"), 0);

    let obj1 = CacheObjectRecord {
        atid: "yt:a".to_string(),
        track_id: "a".to_string(),
        source: TrackSource::Youtube,
        mime_type: "audio/mp4".to_string(),
        size_bytes: 500,
        sha256: "aa".to_string(),
        local_path: "/tmp/a.m4a".to_string(),
        created_at_ms: 100,
        last_accessed_at_ms: 100,
        pinned: false,
    };
    let obj2 = CacheObjectRecord {
        atid: "yt:b".to_string(),
        track_id: "b".to_string(),
        source: TrackSource::Youtube,
        mime_type: "audio/mp4".to_string(),
        size_bytes: 600,
        sha256: "bb".to_string(),
        local_path: "/tmp/b.m4a".to_string(),
        created_at_ms: 100,
        last_accessed_at_ms: 50,
        pinned: true,
    };
    let obj3 = CacheObjectRecord {
        atid: "yt:c".to_string(),
        track_id: "c".to_string(),
        source: TrackSource::Youtube,
        mime_type: "audio/mp4".to_string(),
        size_bytes: 700,
        sha256: "cc".to_string(),
        local_path: "/tmp/c.m4a".to_string(),
        created_at_ms: 100,
        last_accessed_at_ms: 200,
        pinned: false,
    };

    store.upsert_cache_object(&obj1).unwrap();
    store.upsert_cache_object(&obj2).unwrap();
    store.upsert_cache_object(&obj3).unwrap();

    // Total = 1800 bytes. Evict down to <= 1300 bytes -> unpinned oldest `yt:a` (500) must be evicted,
    // leaving pinned `yt:b` (600) + `yt:c` (700) = 1300 bytes.
    let evicted = store.evict_lru(1300).expect("evict_lru");
    assert_eq!(evicted, vec!["yt:a".to_string()]);
    assert!(store.get_cache_object("yt:a").unwrap().is_none());
    assert!(store.get_cache_object("yt:b").unwrap().is_some());
    assert!(store.get_cache_object("yt:c").unwrap().is_some());
}

#[test]
fn unsigned_overflow_rolls_back_whole_batch() {
    let mut db = CacheStore::open_in_memory().unwrap();
    assert!(
        db.merge_stats_events(&[
            make_event("a", 1, 1, "p"),
            make_event("b", u64::MAX, 2, "p")
        ])
        .is_err()
    );
    assert_eq!(db.stats_totals().unwrap().total_events, 0);
    db.set_peer_cursor("p", 10).unwrap();
    assert!(db.set_peer_cursor("p", u64::MAX).is_err());
    assert_eq!(db.get_peer_cursor("p").unwrap(), 10);
    let max = i64::MAX as u64;
    db.merge_stats_events(&[make_event("a", max, 1, "p"), make_event("b", max, 2, "p")])
        .unwrap();
    assert_eq!(db.stats_totals().unwrap().total_play_time_ms, max * 2);
}

#[test]
fn eviction_handles_large_pinned_totals_and_ties() {
    let mut db = CacheStore::open_in_memory().unwrap();
    let max = i64::MAX as u64;
    for id in ["p", "b", "a", "c"] {
        db.upsert_cache_object(&CacheObjectRecord {
            atid: id.into(),
            track_id: id.into(),
            source: TrackSource::Youtube,
            mime_type: String::new(),
            size_bytes: max,
            sha256: String::new(),
            local_path: String::new(),
            created_at_ms: 0,
            last_accessed_at_ms: 10,
            pinned: id == "p",
        })
        .unwrap();
    }
    db.touch_cache_object("c", 1).unwrap();
    assert_eq!(db.total_cache_bytes().unwrap(), u64::MAX);
    assert_eq!(db.evict_lru(u64::MAX).unwrap(), ["a", "b"]);
    assert_eq!(db.total_cache_bytes().unwrap(), max * 2);
    assert_eq!(db.evict_lru(0).unwrap(), ["c"]);
    assert_eq!(db.total_cache_bytes().unwrap(), max);
}

#[test]
fn conflicting_metadata_converges_in_either_order() {
    let a = make_event("same", 123, 456, "device");
    let mut b = a.clone();
    b.song_meta.album = None;
    for events in [[a.clone(), b.clone()], [b, a.clone()]] {
        let mut store = CacheStore::open_in_memory().unwrap();
        store.merge_stats_events(&events).unwrap();
        assert_eq!(store.events_since(0, 10).unwrap(), std::slice::from_ref(&a));
    }
}

#[test]
fn failed_batch_restores_existing_event_and_allows_retry() {
    let mut store = CacheStore::open_in_memory().unwrap();
    let original = make_event("existing", 10, 1, "p");
    store
        .merge_stats_events(std::slice::from_ref(&original))
        .unwrap();
    let update = make_event("existing", 20, 2, "p");
    let invalid = make_event("new", 1, u64::MAX, "p");
    assert!(
        store
            .merge_stats_events(&[update.clone(), invalid])
            .is_err()
    );
    assert_eq!(store.events_since(0, 10).unwrap(), [original]);
    store
        .merge_stats_events(std::slice::from_ref(&update))
        .unwrap();
    assert_eq!(store.events_since(0, 10).unwrap(), [update]);
}

#[test]
fn all_track_sources_round_trip_through_stats_and_cache_objects() {
    let sources = [
        TrackSource::Youtube,
        TrackSource::Spotify,
        TrackSource::Local,
        TrackSource::Soundcloud,
        TrackSource::Tidal,
        TrackSource::Qobuz,
        TrackSource::Deezer,
        TrackSource::Jiosaavn,
        TrackSource::Apple,
    ];
    let mut store = CacheStore::open_in_memory().unwrap();
    let events: Vec<ConnectStatsEvent> = sources
        .iter()
        .enumerate()
        .map(|(i, source)| {
            let mut ev = make_event(&format!("src-{i}"), 1_000, 100 + i as u64, "dev-1");
            ev.song_meta.source = *source;
            ev
        })
        .collect();
    let summary = store.merge_stats_events(&events).unwrap();
    assert_eq!(summary.accepted_count, sources.len() as u32);
    let loaded = store.events_since(0, 20).unwrap();
    assert_eq!(loaded.len(), sources.len());
    for source in sources {
        assert!(loaded.iter().any(|ev| ev.song_meta.source == source));
        let atid = format!("atid-{source:?}");
        store
            .upsert_cache_object(&CacheObjectRecord {
                atid: atid.clone(),
                track_id: "track".into(),
                source,
                mime_type: "audio/flac".into(),
                size_bytes: 128,
                sha256: "00".into(),
                local_path: "/tmp/t.flac".into(),
                created_at_ms: 1,
                last_accessed_at_ms: 1,
                pinned: false,
            })
            .unwrap();
        let rec = store.get_cache_object(&atid).unwrap().unwrap();
        assert_eq!(rec.source, source);
    }
}

#[test]
fn concurrent_wal_writers_merge_stats_and_evict_without_snapshot_error() {
    let unique = format!(
        "at_cache_wal_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let dir = std::env::temp_dir().join(unique);
    std::fs::create_dir_all(&dir).unwrap();
    let db_path = dir.join("cache.sqlite");

    // Seed schema before spawning concurrent writers
    {
        let init = CacheStore::open(&db_path).expect("open init");
        init.upsert_cache_object(&CacheObjectRecord {
            atid: "seed".into(),
            track_id: "t-seed".into(),
            source: TrackSource::Youtube,
            mime_type: "audio/flac".into(),
            size_bytes: 100,
            sha256: "00".into(),
            local_path: "/tmp/seed.flac".into(),
            created_at_ms: 1,
            last_accessed_at_ms: 1,
            pinned: false,
        })
        .expect("seed cache object");
    }

    let p1 = db_path.clone();
    let p2 = db_path.clone();
    let t1 = std::thread::spawn(move || {
        let mut s = CacheStore::open(&p1).expect("open t1");
        for i in 0..20_u64 {
            let ev = make_event(&format!("t1-{i}"), 10_000 + i, 1_000 + i, "d1");
            s.merge_stats_events(&[ev]).expect("t1 merge");
        }
    });
    let t2 = std::thread::spawn(move || {
        let mut s = CacheStore::open(&p2).expect("open t2");
        for i in 0..20_u64 {
            let ev = make_event(&format!("t2-{i}"), 20_000 + i, 1_000 + i, "d2");
            s.merge_stats_events(&[ev]).expect("t2 merge");
            let _ = s.evict_lru(50).expect("t2 evict");
        }
    });

    t1.join().expect("t1 join");
    t2.join().expect("t2 join");

    let verify = CacheStore::open(&db_path).expect("open verify");
    assert_eq!(verify.stats_totals().expect("totals").total_events, 40);

    let _ = std::fs::remove_dir_all(&dir);
}
