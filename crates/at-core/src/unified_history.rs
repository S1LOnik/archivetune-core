// ArchiveTune (2026)
// © Rukamori — github.com/rukamori
// GPL-3.0 License | Contributors: see git history
// Do not remove or alter this notice. - Per GPL-3.0 Section 4 & Section 5

//! Unified Remote History (Spotify + YouTube) and Statistics aggregation engine.
//! Shared between ArchiveTune Desktop (via N-API) and ArchiveTune Android (via UniFFI).

use regex::Regex;
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::{BTreeSet, BinaryHeap, HashMap, HashSet};
use std::sync::LazyLock;
use unicode_normalization::UnicodeNormalization;

/// Deduplication window for merging near-simultaneous remote history entries (±120 seconds).
pub const REMOTE_DEDUP_WINDOW_MS: u64 = 120_000;

/// Deduplication window for matching remote plays against local plays (±180 seconds).
pub const LOCAL_REMOTE_DEDUP_WINDOW_MS: u64 = 180_000;

/// Maximum number of entries returned in `top_tracks` and `top_artists`.
const MAX_TOP_ITEMS: usize = 50;

/// Maximum number of entries returned in `recent_plays`.
const MAX_RECENT_PLAYS: usize = 200;

static NOISY_BRACKET_SUFFIX_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\s*[\[(]\s*(official\s+(music\s+|lyric\s+)?(video|audio)|lyric\s+video|lyrics|audio\s+only|official|hd|hq|4k|mv|m/v|explicit|clean|remaster(?:ed)?(?:\s+\d{4})?)\s*[\])]\s*$",
    )
    .unwrap()
});

static NOISY_DASH_SUFFIX_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\s*[-–—]\s*(official\s+(music\s+|lyric\s+)?(video|audio)|lyric\s+video|lyrics|audio|remaster(?:ed)?(?:\s+\d{4})?|explicit|clean)\s*$",
    )
    .unwrap()
});

static ARTIST_TOPIC_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\s*[-–—]\s*topic\s*$").unwrap());

static MULTI_SPACE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").unwrap());

fn is_combining_mark(c: char) -> bool {
    matches!(
        c,
        '\u{0300}'..='\u{036F}'
            | '\u{1AB0}'..='\u{1AFF}'
            | '\u{1DC0}'..='\u{1DFF}'
            | '\u{20D0}'..='\u{20FF}'
            | '\u{FE20}'..='\u{FE2F}'
    )
}

/// Deserializes `u64` gracefully from `null`, negative numbers, floats, or missing fields (clamping to `0`).
fn deserialize_u64_lenient<'de, D>(deserializer: D) -> Result<u64, D::Error>
where
    D: Deserializer<'de>,
{
    let opt = Option::<serde_json::Value>::deserialize(deserializer)?;
    let Some(val) = opt else {
        return Ok(0);
    };
    match val {
        serde_json::Value::Number(n) => {
            if let Some(u) = n.as_u64() {
                Ok(u)
            } else if let Some(i) = n.as_i64() {
                Ok(i.max(0) as u64)
            } else if let Some(f) = n.as_f64() {
                if f.is_finite() && f > 0.0 {
                    Ok(f.min(u64::MAX as f64) as u64)
                } else {
                    Ok(0)
                }
            } else {
                Ok(0)
            }
        }
        serde_json::Value::String(s) => {
            let trimmed = s.trim();
            if let Ok(u) = trimmed.parse::<u64>() {
                Ok(u)
            } else {
                Ok(trimmed.parse::<i64>().unwrap_or(0).max(0) as u64)
            }
        }
        _ => Ok(0),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HistorySource {
    Local,
    Youtube,
    Spotify,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default,
)]
#[serde(rename_all = "lowercase")]
pub enum DeviceKind {
    Desktop,
    Phone,
    #[default]
    Remote,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryPlayEvent {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub artist: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album: Option<String>,
    #[serde(
        default,
        alias = "thumbnail_url",
        skip_serializing_if = "Option::is_none"
    )]
    pub thumbnail_url: Option<String>,
    #[serde(
        default,
        alias = "duration_ms",
        deserialize_with = "deserialize_u64_lenient"
    )]
    pub duration_ms: u64,
    #[serde(
        default,
        alias = "played_at_ms",
        deserialize_with = "deserialize_u64_lenient"
    )]
    pub played_at_ms: u64,
    pub source: HistorySource,
    #[serde(
        default,
        alias = "device_name",
        skip_serializing_if = "Option::is_none"
    )]
    pub device_name: Option<String>,
    #[serde(default, alias = "device_kind")]
    pub device_kind: DeviceKind,
    #[serde(default, alias = "source_id")]
    pub source_id: String,
}

pub type RemoteHistoryItem = HistoryPlayEvent;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TopTrackStat {
    pub canonical_key: String,
    pub title: String,
    pub artist: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail_url: Option<String>,
    pub play_count: u32,
    pub total_listening_ms: u64,
    pub last_played_at_ms: u64,
    pub sources: Vec<HistorySource>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TopArtistStat {
    pub canonical_artist: String,
    pub artist: String,
    pub play_count: u32,
    pub total_listening_ms: u64,
    pub last_played_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnifiedStats {
    pub total_listening_ms: u64,
    pub total_plays: u32,
    pub desktop_plays: u32,
    pub phone_plays: u32,
    pub remote_plays: u32,
    pub spotify_plays: u32,
    pub youtube_plays: u32,
    pub top_tracks: Vec<TopTrackStat>,
    pub top_artists: Vec<TopArtistStat>,
    pub recent_plays: Vec<HistoryPlayEvent>,
}

/// Unicode-safe normalization: lowercase, strip combining diacritics, keep all Unicode
/// alphanumeric characters (including Cyrillic, CJK, Greek, etc.), and collapse spaces.
fn normalize_unicode_alnum(raw: &str) -> String {
    let lower = raw.trim().to_lowercase();
    let nfd: String = lower.nfd().filter(|&c| !is_combining_mark(c)).collect();

    let mut out = String::with_capacity(nfd.len());
    let mut prev_space = true;
    for c in nfd.chars() {
        if c.is_alphanumeric() {
            out.push(c);
            prev_space = false;
        } else if !prev_space {
            out.push(' ');
            prev_space = true;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Normalizes a track title for matching by stripping noisy video/audio/remaster suffixes
/// while preserving Unicode (Cyrillic, CJK, etc.) and version identifiers like "Nightcore".
pub fn normalize_history_title(title: &str) -> String {
    let mut cleaned = title.trim().to_string();
    // Repeatedly strip trailing noisy suffixes in case multiple are stacked, e.g. "(Official Video) [HD]".
    for _ in 0..4 {
        let next = NOISY_BRACKET_SUFFIX_RE.replace(&cleaned, "").to_string();
        let next = NOISY_DASH_SUFFIX_RE.replace(&next, "").to_string();
        let next = next.trim().to_string();
        if next == cleaned {
            break;
        }
        cleaned = next;
    }
    let collapsed = MULTI_SPACE_RE.replace_all(&cleaned, " ");
    normalize_unicode_alnum(collapsed.trim())
}

/// Normalizes an artist name for matching by stripping YouTube's `"- Topic"` suffix
/// and normalizing Unicode/whitespace.
pub fn normalize_history_artist(artist: &str) -> String {
    let stripped = ARTIST_TOPIC_RE.replace(artist.trim(), "");
    let collapsed = MULTI_SPACE_RE.replace_all(stripped.trim(), " ");
    normalize_unicode_alnum(collapsed.trim())
}

/// Returns a canonical `"normalized_title::normalized_artist"` key for deduplication.
pub fn canonical_track_key(title: &str, artist: &str) -> String {
    format!(
        "{}::{}",
        normalize_history_title(title),
        normalize_history_artist(artist)
    )
}

fn clean_opt_str(val: Option<&str>) -> Option<String> {
    val.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Scores how metadata-rich an entry is for tie-breaking duplicates.
fn metadata_richness_score(item: &HistoryPlayEvent) -> u32 {
    let mut score = 0u32;
    if clean_opt_str(item.thumbnail_url.as_deref()).is_some() {
        score += 4;
    }
    if item.duration_ms > 0 {
        score += 2;
    }
    if clean_opt_str(item.album.as_deref()).is_some() {
        score += 2;
    }
    if clean_opt_str(item.device_name.as_deref()).is_some() {
        score += 1;
    }
    if !item.source_id.trim().is_empty() {
        score += 1;
    }
    score
}

#[derive(Debug, Clone)]
struct PreparedKeys {
    norm_title: String,
    norm_artist: String,
    trimmed_source_id: String,
}

impl PreparedKeys {
    fn from_event(item: &HistoryPlayEvent) -> Self {
        Self {
            norm_title: normalize_history_title(&item.title),
            norm_artist: normalize_history_artist(&item.artist),
            trimmed_source_id: item.source_id.trim().to_string(),
        }
    }
}

#[inline]
fn artists_match(artist_a: &str, artist_b: &str) -> bool {
    if artist_a.is_empty() || artist_b.is_empty() {
        return artist_a == artist_b;
    }
    artist_a == artist_b || artist_a.contains(artist_b) || artist_b.contains(artist_a)
}

fn remove_from_bucket<K: Eq + std::hash::Hash>(
    map: &mut HashMap<K, Vec<usize>>,
    key: &K,
    idx: usize,
) {
    if let Some(list) = map.get_mut(key) {
        if let Some(pos) = list.iter().position(|&entry| entry == idx) {
            list.swap_remove(pos);
        }
        if list.is_empty() {
            map.remove(key);
        }
    }
}

/// Merges two duplicate remote items, keeping the richer entry's identity/source
/// while backfilling any missing optional metadata from the other entry.
/// Returns `(merged_item, incoming_was_primary)`.
fn merge_two_remote_items(
    existing: &HistoryPlayEvent,
    incoming: &HistoryPlayEvent,
) -> (HistoryPlayEvent, bool) {
    let existing_score = metadata_richness_score(existing);
    let incoming_score = metadata_richness_score(incoming);

    let incoming_is_primary = incoming_score > existing_score
        || (incoming_score == existing_score && incoming.played_at_ms > existing.played_at_ms);
    let (primary, secondary) = if incoming_is_primary {
        (incoming, existing)
    } else {
        (existing, incoming)
    };

    let mut merged = primary.clone();
    if clean_opt_str(merged.album.as_deref()).is_none() {
        merged.album = clean_opt_str(secondary.album.as_deref());
    }
    if clean_opt_str(merged.thumbnail_url.as_deref()).is_none() {
        merged.thumbnail_url = clean_opt_str(secondary.thumbnail_url.as_deref());
    }
    if merged.duration_ms == 0 && secondary.duration_ms > 0 {
        merged.duration_ms = secondary.duration_ms;
    }
    if clean_opt_str(merged.device_name.as_deref()).is_none() {
        merged.device_name = clean_opt_str(secondary.device_name.as_deref());
    }
    (merged, incoming_is_primary)
}

fn sort_events_newest_first(items: &mut [HistoryPlayEvent]) {
    items.sort_by(|a, b| {
        b.played_at_ms
            .cmp(&a.played_at_ms)
            .then_with(|| a.id.cmp(&b.id))
    });
}

fn merge_remote_history_with_keys(
    youtube_items: &[RemoteHistoryItem],
    spotify_items: &[RemoteHistoryItem],
) -> Vec<(RemoteHistoryItem, PreparedKeys)> {
    let mut combined: Vec<RemoteHistoryItem> =
        Vec::with_capacity(youtube_items.len() + spotify_items.len());
    for item in youtube_items.iter().chain(spotify_items.iter()) {
        if item.title.trim().is_empty() && item.artist.trim().is_empty() {
            continue;
        }
        let mut cleaned = item.clone();
        cleaned.title = cleaned.title.trim().to_string();
        cleaned.artist = cleaned.artist.trim().to_string();
        cleaned.album = clean_opt_str(cleaned.album.as_deref());
        cleaned.thumbnail_url = clean_opt_str(cleaned.thumbnail_url.as_deref());
        cleaned.device_name = clean_opt_str(cleaned.device_name.as_deref());
        combined.push(cleaned);
    }

    sort_events_newest_first(&mut combined);

    let mut deduped: Vec<(RemoteHistoryItem, PreparedKeys)> = Vec::with_capacity(combined.len());
    // Active sliding-window indices: because `combined` is sorted newest-first and merges never
    // increase an existing entry's timestamp, any entry with `ts > item.played_at_ms + 120s` can
    // never match `item` or any subsequent (older) item and is evicted permanently.
    let mut by_source_id: HashMap<(HistorySource, String), Vec<usize>> = HashMap::new();
    let mut by_norm_title: HashMap<String, Vec<usize>> = HashMap::new();
    let mut active_heap: BinaryHeap<(u64, usize)> = BinaryHeap::new();

    for item in combined {
        let item_keys = PreparedKeys::from_event(&item);
        let cutoff = item.played_at_ms.saturating_add(REMOTE_DEDUP_WINDOW_MS);

        while let Some(&(heap_ts, idx)) = active_heap.peek() {
            if heap_ts <= cutoff {
                break;
            }
            active_heap.pop();
            // Skip stale heap entries pushed before a merge lowered `deduped[idx].0.played_at_ms`.
            if deduped[idx].0.played_at_ms != heap_ts {
                continue;
            }
            let (ref ev, ref keys) = deduped[idx];
            if !keys.trimmed_source_id.is_empty() {
                remove_from_bucket(
                    &mut by_source_id,
                    &(ev.source, keys.trimmed_source_id.clone()),
                    idx,
                );
            }
            if !keys.norm_title.is_empty() {
                remove_from_bucket(&mut by_norm_title, &keys.norm_title, idx);
            }
        }

        // Preserve exact earliest-index (`deduped.iter().position(...)`) tie-breaking.
        let mut best_pos: Option<usize> = None;
        if !item_keys.trimmed_source_id.is_empty()
            && let Some(bucket) =
                by_source_id.get(&(item.source, item_keys.trimmed_source_id.clone()))
        {
            for &idx in bucket {
                if best_pos.is_some_and(|b| idx >= b) {
                    continue;
                }
                if deduped[idx].0.played_at_ms.abs_diff(item.played_at_ms) <= REMOTE_DEDUP_WINDOW_MS
                {
                    best_pos = Some(idx);
                }
            }
        }
        if !item_keys.norm_title.is_empty()
            && let Some(bucket) = by_norm_title.get(&item_keys.norm_title)
        {
            for &idx in bucket {
                if best_pos.is_some_and(|b| idx >= b) {
                    continue;
                }
                if deduped[idx].0.played_at_ms.abs_diff(item.played_at_ms) <= REMOTE_DEDUP_WINDOW_MS
                    && artists_match(&deduped[idx].1.norm_artist, &item_keys.norm_artist)
                {
                    best_pos = Some(idx);
                }
            }
        }

        if let Some(pos) = best_pos {
            let old_ts = deduped[pos].0.played_at_ms;
            let old_source = deduped[pos].0.source;
            let (merged, incoming_was_primary) = merge_two_remote_items(&deduped[pos].0, &item);
            if incoming_was_primary {
                let old_source_id = deduped[pos].1.trimmed_source_id.clone();
                let old_norm_title = deduped[pos].1.norm_title.clone();
                if old_source != merged.source || old_source_id != item_keys.trimmed_source_id {
                    if !old_source_id.is_empty() {
                        remove_from_bucket(&mut by_source_id, &(old_source, old_source_id), pos);
                    }
                    if !item_keys.trimmed_source_id.is_empty() {
                        by_source_id
                            .entry((merged.source, item_keys.trimmed_source_id.clone()))
                            .or_default()
                            .push(pos);
                    }
                }
                if old_norm_title != item_keys.norm_title {
                    if !old_norm_title.is_empty() {
                        remove_from_bucket(&mut by_norm_title, &old_norm_title, pos);
                    }
                    if !item_keys.norm_title.is_empty() {
                        by_norm_title
                            .entry(item_keys.norm_title.clone())
                            .or_default()
                            .push(pos);
                    }
                }
                let new_ts = merged.played_at_ms;
                deduped[pos] = (merged, item_keys);
                if new_ts != old_ts {
                    active_heap.push((new_ts, pos));
                }
            } else {
                deduped[pos].0 = merged;
            }
        } else {
            let idx = deduped.len();
            let ts = item.played_at_ms;
            if !item_keys.trimmed_source_id.is_empty() {
                by_source_id
                    .entry((item.source, item_keys.trimmed_source_id.clone()))
                    .or_default()
                    .push(idx);
            }
            if !item_keys.norm_title.is_empty() {
                by_norm_title
                    .entry(item_keys.norm_title.clone())
                    .or_default()
                    .push(idx);
            }
            active_heap.push((ts, idx));
            deduped.push((item, item_keys));
        }
    }

    deduped.sort_by(|(a, _), (b, _)| {
        b.played_at_ms
            .cmp(&a.played_at_ms)
            .then_with(|| a.id.cmp(&b.id))
    });
    deduped
}

/// Merges YouTube Music and Spotify remote history into a single chronological list (newest first),
/// deduplicating near-simultaneous duplicate entries (±120 seconds) and preferring richer metadata.
pub fn merge_remote_history(
    youtube_items: &[RemoteHistoryItem],
    spotify_items: &[RemoteHistoryItem],
) -> Vec<RemoteHistoryItem> {
    merge_remote_history_with_keys(youtube_items, spotify_items)
        .into_iter()
        .map(|(item, _)| item)
        .collect()
}

fn in_time_window(played_at_ms: u64, window_start_ms: u64, window_end_ms: u64) -> bool {
    if window_end_ms == 0 {
        played_at_ms >= window_start_ms
    } else if window_start_ms > window_end_ms {
        false
    } else {
        played_at_ms >= window_start_ms && played_at_ms <= window_end_ms
    }
}

/// Aggregates Local (Desktop + Phone) plays with Remote (Spotify + YouTube) history into unified statistics.
/// Overlapping plays within ±180 seconds are counted once, preferring the local event's exact duration and device info.
/// If `window_end_ms == 0`, no upper time bound is applied.
pub fn aggregate_unified_stats(
    local_events: &[HistoryPlayEvent],
    remote_items: &[RemoteHistoryItem],
    window_start_ms: u64,
    window_end_ms: u64,
) -> UnifiedStats {
    if window_end_ms > 0 && window_start_ms > window_end_ms {
        return UnifiedStats::default();
    }

    let mut seen_local_ids = HashSet::new();
    let mut accepted_locals: Vec<HistoryPlayEvent> = Vec::new();
    let mut local_keys: Vec<PreparedKeys> = Vec::new();

    for ev in local_events {
        if !in_time_window(ev.played_at_ms, window_start_ms, window_end_ms) {
            continue;
        }
        if ev.title.trim().is_empty() && ev.artist.trim().is_empty() {
            continue;
        }
        if !ev.id.trim().is_empty() && !seen_local_ids.insert(ev.id.clone()) {
            continue;
        }
        local_keys.push(PreparedKeys::from_event(ev));
        accepted_locals.push(ev.clone());
    }

    // Filter remote items to the requested window before ±120s deduplication so out-of-window
    // duplicates cannot shift an in-window play outside the window, then suppress overlaps with
    // local plays within ±180s using a time-sorted sliding window + exact-key lookup maps.
    let window_remotes: Vec<RemoteHistoryItem> = remote_items
        .iter()
        .filter(|item| in_time_window(item.played_at_ms, window_start_ms, window_end_ms))
        .cloned()
        .collect();
    let merged_remotes = merge_remote_history_with_keys(&window_remotes, &[]);

    let mut local_order: Vec<usize> = (0..accepted_locals.len()).collect();
    local_order.sort_by(|&a, &b| {
        accepted_locals[b]
            .played_at_ms
            .cmp(&accepted_locals[a].played_at_ms)
    });

    let mut kept_remotes: Vec<(HistoryPlayEvent, PreparedKeys)> =
        Vec::with_capacity(merged_remotes.len());
    {
        let mut active_by_source_id: HashMap<(HistorySource, &str), Vec<usize>> = HashMap::new();
        let mut active_by_norm_title: HashMap<&str, Vec<usize>> = HashMap::new();
        let mut win_left = 0usize;
        let mut win_right = 0usize;

        for (remote, r_keys) in merged_remotes {
            let upper_bound = remote
                .played_at_ms
                .saturating_add(LOCAL_REMOTE_DEDUP_WINDOW_MS);
            let lower_bound = remote
                .played_at_ms
                .saturating_sub(LOCAL_REMOTE_DEDUP_WINDOW_MS);

            while win_left < win_right
                && accepted_locals[local_order[win_left]].played_at_ms > upper_bound
            {
                let li = local_order[win_left];
                let lk = &local_keys[li];
                if !lk.trimmed_source_id.is_empty() {
                    remove_from_bucket(
                        &mut active_by_source_id,
                        &(accepted_locals[li].source, lk.trimmed_source_id.as_str()),
                        li,
                    );
                }
                if !lk.norm_title.is_empty() {
                    remove_from_bucket(&mut active_by_norm_title, &lk.norm_title.as_str(), li);
                }
                win_left += 1;
            }

            while win_right < local_order.len()
                && accepted_locals[local_order[win_right]].played_at_ms > upper_bound
            {
                win_right += 1;
                win_left = win_right;
            }

            while win_right < local_order.len()
                && accepted_locals[local_order[win_right]].played_at_ms >= lower_bound
            {
                let li = local_order[win_right];
                let lk = &local_keys[li];
                if !lk.trimmed_source_id.is_empty() {
                    active_by_source_id
                        .entry((accepted_locals[li].source, lk.trimmed_source_id.as_str()))
                        .or_default()
                        .push(li);
                }
                if !lk.norm_title.is_empty() {
                    active_by_norm_title
                        .entry(lk.norm_title.as_str())
                        .or_default()
                        .push(li);
                }
                win_right += 1;
            }

            let source_id_overlap = !r_keys.trimmed_source_id.is_empty()
                && active_by_source_id
                    .contains_key(&(remote.source, r_keys.trimmed_source_id.as_str()));
            let title_artist_overlap = !source_id_overlap
                && !r_keys.norm_title.is_empty()
                && active_by_norm_title
                    .get(r_keys.norm_title.as_str())
                    .is_some_and(|bucket| {
                        bucket.iter().any(|&li| {
                            artists_match(&local_keys[li].norm_artist, &r_keys.norm_artist)
                        })
                    });

            if !source_id_overlap && !title_artist_overlap {
                kept_remotes.push((remote, r_keys));
            }
        }
    }

    let mut accepted_events: Vec<(HistoryPlayEvent, PreparedKeys)> =
        Vec::with_capacity(accepted_locals.len() + kept_remotes.len());
    accepted_events.extend(accepted_locals.into_iter().zip(local_keys));
    accepted_events.extend(kept_remotes);
    accepted_events.sort_by(|(a, _), (b, _)| {
        b.played_at_ms
            .cmp(&a.played_at_ms)
            .then_with(|| a.id.cmp(&b.id))
    });

    let mut stats = UnifiedStats::default();
    struct TrackAcc {
        canonical_key: String,
        title: String,
        artist: String,
        album: Option<String>,
        thumbnail_url: Option<String>,
        play_count: u32,
        total_listening_ms: u64,
        last_played_at_ms: u64,
        sources: BTreeSet<HistorySource>,
    }
    struct ArtistAcc {
        canonical_artist: String,
        artist: String,
        play_count: u32,
        total_listening_ms: u64,
        last_played_at_ms: u64,
    }

    let mut track_map: HashMap<String, TrackAcc> = HashMap::new();
    let mut artist_map: HashMap<String, ArtistAcc> = HashMap::new();

    for (ev, keys) in &accepted_events {
        stats.total_plays = stats.total_plays.saturating_add(1);
        stats.total_listening_ms = stats.total_listening_ms.saturating_add(ev.duration_ms);

        match ev.device_kind {
            DeviceKind::Desktop => stats.desktop_plays = stats.desktop_plays.saturating_add(1),
            DeviceKind::Phone => stats.phone_plays = stats.phone_plays.saturating_add(1),
            DeviceKind::Remote => stats.remote_plays = stats.remote_plays.saturating_add(1),
        }

        match ev.source {
            HistorySource::Spotify => stats.spotify_plays = stats.spotify_plays.saturating_add(1),
            HistorySource::Youtube => stats.youtube_plays = stats.youtube_plays.saturating_add(1),
            HistorySource::Local => {}
        }

        let t_key = format!("{}::{}", keys.norm_title, keys.norm_artist);
        let t_entry = track_map.entry(t_key.clone()).or_insert_with(|| TrackAcc {
            canonical_key: t_key,
            title: ev.title.trim().to_string(),
            artist: ev.artist.trim().to_string(),
            album: clean_opt_str(ev.album.as_deref()),
            thumbnail_url: clean_opt_str(ev.thumbnail_url.as_deref()),
            play_count: 0,
            total_listening_ms: 0,
            last_played_at_ms: ev.played_at_ms,
            sources: BTreeSet::new(),
        });
        t_entry.play_count = t_entry.play_count.saturating_add(1);
        t_entry.total_listening_ms = t_entry.total_listening_ms.saturating_add(ev.duration_ms);
        t_entry.last_played_at_ms = t_entry.last_played_at_ms.max(ev.played_at_ms);
        t_entry.sources.insert(ev.source);
        if t_entry.album.is_none() {
            t_entry.album = clean_opt_str(ev.album.as_deref());
        }
        if t_entry.thumbnail_url.is_none() {
            t_entry.thumbnail_url = clean_opt_str(ev.thumbnail_url.as_deref());
        }

        if !keys.norm_artist.is_empty() {
            let a_key = &keys.norm_artist;
            if let Some(a_entry) = artist_map.get_mut(a_key) {
                a_entry.play_count = a_entry.play_count.saturating_add(1);
                a_entry.total_listening_ms =
                    a_entry.total_listening_ms.saturating_add(ev.duration_ms);
                a_entry.last_played_at_ms = a_entry.last_played_at_ms.max(ev.played_at_ms);
            } else {
                let clean_artist = ARTIST_TOPIC_RE
                    .replace(ev.artist.trim(), "")
                    .trim()
                    .to_string();
                artist_map.insert(
                    a_key.clone(),
                    ArtistAcc {
                        canonical_artist: a_key.clone(),
                        artist: if clean_artist.is_empty() {
                            ev.artist.trim().to_string()
                        } else {
                            clean_artist
                        },
                        play_count: 1,
                        total_listening_ms: ev.duration_ms,
                        last_played_at_ms: ev.played_at_ms,
                    },
                );
            }
        }
    }

    let mut top_tracks: Vec<TopTrackStat> = track_map
        .into_values()
        .map(|acc| TopTrackStat {
            canonical_key: acc.canonical_key,
            title: acc.title,
            artist: acc.artist,
            album: acc.album,
            thumbnail_url: acc.thumbnail_url,
            play_count: acc.play_count,
            total_listening_ms: acc.total_listening_ms,
            last_played_at_ms: acc.last_played_at_ms,
            sources: acc.sources.into_iter().collect(),
        })
        .collect();
    top_tracks.sort_by(|a, b| {
        b.play_count
            .cmp(&a.play_count)
            .then_with(|| b.total_listening_ms.cmp(&a.total_listening_ms))
            .then_with(|| b.last_played_at_ms.cmp(&a.last_played_at_ms))
            .then_with(|| a.title.cmp(&b.title))
    });
    top_tracks.truncate(MAX_TOP_ITEMS);
    stats.top_tracks = top_tracks;

    let mut top_artists: Vec<TopArtistStat> = artist_map
        .into_values()
        .map(|acc| TopArtistStat {
            canonical_artist: acc.canonical_artist,
            artist: acc.artist,
            play_count: acc.play_count,
            total_listening_ms: acc.total_listening_ms,
            last_played_at_ms: acc.last_played_at_ms,
        })
        .collect();
    top_artists.sort_by(|a, b| {
        b.play_count
            .cmp(&a.play_count)
            .then_with(|| b.total_listening_ms.cmp(&a.total_listening_ms))
            .then_with(|| b.last_played_at_ms.cmp(&a.last_played_at_ms))
            .then_with(|| a.artist.cmp(&b.artist))
    });
    top_artists.truncate(MAX_TOP_ITEMS);
    stats.top_artists = top_artists;

    accepted_events.truncate(MAX_RECENT_PLAYS);
    stats.recent_plays = accepted_events.into_iter().map(|(ev, _)| ev).collect();

    stats
}

#[cfg(test)]
mod tests {
    use super::*;

    #[allow(clippy::too_many_arguments)] // Fixture arguments mirror the varied event fields.
    fn make_event(
        id: &str,
        title: &str,
        artist: &str,
        duration_ms: u64,
        played_at_ms: u64,
        source: HistorySource,
        device_kind: DeviceKind,
        source_id: &str,
    ) -> HistoryPlayEvent {
        HistoryPlayEvent {
            id: id.to_string(),
            title: title.to_string(),
            artist: artist.to_string(),
            album: None,
            thumbnail_url: None,
            duration_ms,
            played_at_ms,
            source,
            device_name: None,
            device_kind,
            source_id: source_id.to_string(),
        }
    }

    #[test]
    fn normalization_strips_noisy_suffixes_and_preserves_unicode() {
        assert_eq!(
            normalize_history_title("  Nightcall (Official Video) [HD] "),
            "nightcall"
        );
        assert_eq!(
            normalize_history_title("Midnight City - Official Music Video"),
            "midnight city"
        );
        assert_eq!(normalize_history_artist("Kavinsky - Topic"), "kavinsky");

        // Cyrillic / Unicode preserved
        assert_eq!(
            normalize_history_title("Кукушка (Official Audio)"),
            "кукушка"
        );
        assert_eq!(normalize_history_artist("Кино - Topic"), "кино");

        // Nightcore preserved (not stripped)
        assert_eq!(
            normalize_history_title("Rockefeller Street (Nightcore) (Official Video)"),
            "rockefeller street nightcore"
        );
    }

    #[test]
    fn merge_remote_history_orders_newest_first_and_dedups_richer() {
        let yt = vec![
            HistoryPlayEvent {
                id: "yt-1".to_string(),
                title: "Nightcall (Official Video)".to_string(),
                artist: "Kavinsky - Topic".to_string(),
                album: None,
                thumbnail_url: None,
                duration_ms: 0,
                played_at_ms: 1_000_000,
                source: HistorySource::Youtube,
                device_name: None,
                device_kind: DeviceKind::Remote,
                source_id: "MV_3Dpw-BRY".to_string(),
            },
            make_event(
                "yt-2",
                "Кукушка",
                "Кино",
                390_000,
                2_000_000,
                HistorySource::Youtube,
                DeviceKind::Remote,
                "yt-kino-1",
            ),
        ];

        let sp = vec![
            HistoryPlayEvent {
                id: "sp-1".to_string(),
                title: "Nightcall".to_string(),
                artist: "Kavinsky".to_string(),
                album: Some("OutRun".to_string()),
                thumbnail_url: Some("https://i.scdn.co/image/nightcall.jpg".to_string()),
                duration_ms: 258_000,
                played_at_ms: 1_060_000, // +60s within ±120s window
                source: HistorySource::Spotify,
                device_name: Some("Spotify Web".to_string()),
                device_kind: DeviceKind::Remote,
                source_id: "spotify:track:0U0ldCRmgCqhVvD6ksG63j".to_string(),
            },
            make_event(
                "sp-2",
                "Resonance",
                "HOME",
                212_000,
                500_000,
                HistorySource::Spotify,
                DeviceKind::Remote,
                "spotify:track:res",
            ),
        ];

        let merged = merge_remote_history(&yt, &sp);
        assert_eq!(merged.len(), 3);
        assert_eq!(merged[0].id, "yt-2"); // 2_000_000
        assert_eq!(merged[1].id, "sp-1"); // richer Spotify entry won over yt-1
        assert_eq!(merged[1].album.as_deref(), Some("OutRun"));
        assert_eq!(merged[1].duration_ms, 258_000);
        assert_eq!(merged[2].id, "sp-2"); // 500_000
    }

    #[test]
    fn aggregate_unified_stats_prevents_double_counting_local_and_remote() {
        let local = vec![
            make_event(
                "loc-1",
                "Nightcall",
                "Kavinsky",
                245_000, // exact local listening duration
                1_000_000,
                HistorySource::Local,
                DeviceKind::Desktop,
                "local-file-1",
            ),
            make_event(
                "loc-2",
                "Кино - Группа крови",
                "Кино",
                280_000,
                2_000_000,
                HistorySource::Youtube,
                DeviceKind::Phone,
                "yt-phone-1",
            ),
        ];

        let remote = vec![
            // Overlaps loc-1 within ±180s -> MUST NOT be double-counted
            make_event(
                "sp-dup",
                "Nightcall (Remastered)",
                "Kavinsky",
                258_000,
                1_120_000, // +120s
                HistorySource::Spotify,
                DeviceKind::Remote,
                "sp-nightcall",
            ),
            // Distinct remote play outside ±180s -> MUST be counted
            make_event(
                "sp-unique",
                "Resonance",
                "HOME",
                212_000,
                3_000_000,
                HistorySource::Spotify,
                DeviceKind::Remote,
                "sp-res",
            ),
            // Distinct YouTube remote play -> MUST be counted
            make_event(
                "yt-unique",
                "Rockefeller Street (Nightcore) (Official Video)",
                "Getter Jaani - Topic",
                190_000,
                3_500_000,
                HistorySource::Youtube,
                DeviceKind::Remote,
                "yt-nc",
            ),
        ];

        let stats = aggregate_unified_stats(&local, &remote, 0, 0);
        assert_eq!(stats.total_plays, 4);
        assert_eq!(stats.desktop_plays, 1);
        assert_eq!(stats.phone_plays, 1);
        assert_eq!(stats.remote_plays, 2);
        assert_eq!(stats.spotify_plays, 1);
        assert_eq!(stats.youtube_plays, 2); // loc-2 (youtube on phone) + yt-unique
        assert_eq!(
            stats.total_listening_ms,
            245_000 + 280_000 + 212_000 + 190_000
        );
        assert_eq!(stats.recent_plays.len(), 4);
        assert_eq!(stats.recent_plays[0].id, "yt-unique");
    }

    #[test]
    fn handles_empty_inputs_missing_fields_and_time_window() {
        let empty = aggregate_unified_stats(&[], &[], 0, 0);
        assert_eq!(empty.total_plays, 0);
        assert_eq!(empty.total_listening_ms, 0);
        assert!(empty.top_tracks.is_empty());

        // Lenient JSON deserialization with null/negative/missing duration_ms & played_at_ms
        let json = r#"[
            {
                "id": "1",
                "title": "Привет",
                "artist": "Тест",
                "duration_ms": null,
                "played_at_ms": -50,
                "source": "spotify",
                "source_id": "sp1"
            },
            {
                "id": "2",
                "title": "In Window",
                "artist": "Artist",
                "durationMs": 120000,
                "playedAtMs": 5000,
                "source": "youtube",
                "sourceId": "yt2"
            }
        ]"#;
        let items: Vec<RemoteHistoryItem> = serde_json::from_str(json).expect("lenient json");
        assert_eq!(items[0].duration_ms, 0);
        assert_eq!(items[0].played_at_ms, 0);
        assert_eq!(items[0].device_kind, DeviceKind::Remote);

        // Window filtering [1000, 10000] excludes item "1" (played_at_ms = 0)
        let stats = aggregate_unified_stats(&[], &items, 1000, 10_000);
        assert_eq!(stats.total_plays, 1);
        assert_eq!(stats.total_listening_ms, 120_000);
        assert_eq!(stats.youtube_plays, 1);

        // Inverted window returns empty stats
        let inverted = aggregate_unified_stats(&[], &items, 10_000, 1_000);
        assert_eq!(inverted.total_plays, 0);
    }

    #[test]
    fn deserializes_u64_max_string_and_keeps_in_window_play_with_out_of_window_dup() {
        let json = r#"[
            {
                "id": "u64max",
                "title": "Big",
                "artist": "Artist",
                "durationMs": "18446744073709551615",
                "playedAtMs": 5000,
                "source": "youtube",
                "sourceId": "big1"
            }
        ]"#;
        let items: Vec<RemoteHistoryItem> = serde_json::from_str(json).expect("u64 max json");
        assert_eq!(items[0].duration_ms, u64::MAX);

        let remotes = vec![
            RemoteHistoryItem {
                id: "in-win".into(),
                title: "Same Track".into(),
                artist: "Artist".into(),
                album: None,
                thumbnail_url: None,
                duration_ms: 180_000,
                played_at_ms: 100_000,
                source: HistorySource::Youtube,
                device_name: None,
                device_kind: DeviceKind::Remote,
                source_id: "yt-same".into(),
            },
            RemoteHistoryItem {
                id: "out-win".into(),
                title: "Same Track".into(),
                artist: "Artist".into(),
                album: None,
                thumbnail_url: None,
                duration_ms: 180_000,
                played_at_ms: 150_000,
                source: HistorySource::Youtube,
                device_name: None,
                device_kind: DeviceKind::Remote,
                source_id: "yt-same".into(),
            },
        ];
        let stats = aggregate_unified_stats(&[], &remotes, 0, 120_000);
        assert_eq!(stats.total_plays, 1);
        assert_eq!(stats.total_listening_ms, 180_000);
    }

    fn ref_items_match_for_dedup(
        a: &HistoryPlayEvent,
        b: &HistoryPlayEvent,
        window_ms: u64,
    ) -> bool {
        if a.played_at_ms.abs_diff(b.played_at_ms) > window_ms {
            return false;
        }
        if a.source == b.source
            && !a.source_id.trim().is_empty()
            && a.source_id.trim() == b.source_id.trim()
        {
            return true;
        }
        let title_a = normalize_history_title(&a.title);
        let title_b = normalize_history_title(&b.title);
        if title_a.is_empty() || title_b.is_empty() || title_a != title_b {
            return false;
        }
        let artist_a = normalize_history_artist(&a.artist);
        let artist_b = normalize_history_artist(&b.artist);
        if artist_a.is_empty() || artist_b.is_empty() {
            return artist_a == artist_b;
        }
        artist_a == artist_b || artist_a.contains(&artist_b) || artist_b.contains(&artist_a)
    }

    fn ref_merge_remote_history(
        youtube_items: &[RemoteHistoryItem],
        spotify_items: &[RemoteHistoryItem],
    ) -> Vec<RemoteHistoryItem> {
        let mut combined: Vec<RemoteHistoryItem> =
            Vec::with_capacity(youtube_items.len() + spotify_items.len());
        for item in youtube_items.iter().chain(spotify_items.iter()) {
            if item.title.trim().is_empty() && item.artist.trim().is_empty() {
                continue;
            }
            let mut cleaned = item.clone();
            cleaned.title = cleaned.title.trim().to_string();
            cleaned.artist = cleaned.artist.trim().to_string();
            cleaned.album = clean_opt_str(cleaned.album.as_deref());
            cleaned.thumbnail_url = clean_opt_str(cleaned.thumbnail_url.as_deref());
            cleaned.device_name = clean_opt_str(cleaned.device_name.as_deref());
            combined.push(cleaned);
        }
        sort_events_newest_first(&mut combined);
        let mut deduped: Vec<RemoteHistoryItem> = Vec::with_capacity(combined.len());
        for item in combined {
            if let Some(pos) = deduped.iter().position(|existing| {
                ref_items_match_for_dedup(existing, &item, REMOTE_DEDUP_WINDOW_MS)
            }) {
                deduped[pos] = merge_two_remote_items(&deduped[pos], &item).0;
            } else {
                deduped.push(item);
            }
        }
        sort_events_newest_first(&mut deduped);
        deduped
    }

    #[test]
    fn sliding_window_merge_and_stats_match_bruteforce_reference() {
        let base_ts = 1_700_000_000_000u64;
        let mut yt = Vec::new();
        let mut sp = Vec::new();
        let mut locals = Vec::new();

        // Include chained merges where incoming is richer and lowers the bucket timestamp,
        // exact ±120s/±180s boundaries, artist `contains` fallback, empty artists, and source_id-only matches.
        yt.push(HistoryPlayEvent {
            id: "yt-chain-1".into(),
            title: "Starlight (Official Video)".into(),
            artist: "Muse - Topic".into(),
            album: None,
            thumbnail_url: None,
            duration_ms: 0,
            played_at_ms: base_ts + 240_000,
            source: HistorySource::Youtube,
            device_name: None,
            device_kind: DeviceKind::Remote,
            source_id: "yt-1".into(),
        });
        sp.push(HistoryPlayEvent {
            id: "sp-chain-2".into(),
            title: "Starlight".into(),
            artist: "Muse feat. Orchestra".into(),
            album: Some("Black Holes".into()),
            thumbnail_url: Some("https://img/cover.jpg".into()),
            duration_ms: 240_000,
            played_at_ms: base_ts + 130_000, // 110s earlier -> merges & lowers ts to +130_000
            source: HistorySource::Spotify,
            device_name: Some("Phone".into()),
            device_kind: DeviceKind::Remote,
            source_id: "sp-1".into(),
        });
        yt.push(HistoryPlayEvent {
            id: "yt-chain-3".into(),
            title: "Starlight [HD]".into(),
            artist: "Muse".into(),
            album: None,
            thumbnail_url: None,
            duration_ms: 239_000,
            played_at_ms: base_ts + 20_000, // 110s earlier than lowered +130_000 -> merges too!
            source: HistorySource::Youtube,
            device_name: None,
            device_kind: DeviceKind::Remote,
            source_id: "yt-3".into(),
        });
        // Exact boundary 120_000 vs 120_001 ms
        yt.push(make_event(
            "b-1",
            "Boundary",
            "Band",
            180_000,
            base_ts + 500_000,
            HistorySource::Youtube,
            DeviceKind::Remote,
            "b1",
        ));
        sp.push(make_event(
            "b-2",
            "Boundary",
            "Band",
            180_000,
            base_ts + 380_000, // exact 120_000 diff -> merges
            HistorySource::Spotify,
            DeviceKind::Remote,
            "b2",
        ));
        sp.push(make_event(
            "b-3",
            "Boundary",
            "Band",
            180_000,
            base_ts + 259_999, // 120_001 diff from 380_000 -> distinct
            HistorySource::Spotify,
            DeviceKind::Remote,
            "b3",
        ));
        // Same source_id with different title
        yt.push(make_event(
            "sid-1",
            "Original Name",
            "Creator",
            100_000,
            base_ts + 800_000,
            HistorySource::Youtube,
            DeviceKind::Remote,
            "same-id",
        ));
        yt.push(make_event(
            "sid-2",
            "Renamed Title",
            "Other",
            200_000,
            base_ts + 750_000,
            HistorySource::Youtube,
            DeviceKind::Remote,
            "same-id",
        ));
        // Empty-artist exact match vs non-empty mismatch
        yt.push(make_event(
            "ea-1",
            "Untitled Track",
            "",
            120_000,
            base_ts + 900_000,
            HistorySource::Youtube,
            DeviceKind::Remote,
            "",
        ));
        sp.push(make_event(
            "ea-2",
            "Untitled Track",
            "",
            120_000,
            base_ts + 890_000,
            HistorySource::Spotify,
            DeviceKind::Remote,
            "",
        ));
        sp.push(make_event(
            "ea-3",
            "Untitled Track",
            "Someone",
            120_000,
            base_ts + 885_000,
            HistorySource::Spotify,
            DeviceKind::Remote,
            "",
        ));

        // Deterministic synthetic mix with clusters, artist substrings, and local overlaps
        for i in 0..80u64 {
            let track = i % 11;
            let ts = base_ts + 1_000_000 + (i * 37_000) % 900_000;
            let ev = make_event(
                &format!("syn-yt-{i}"),
                &format!("Track {track} (Official Audio)"),
                if i % 3 == 0 {
                    format!("Artist {} - Topic", track % 5)
                } else {
                    format!("Artist {} feat. Guest", track % 5)
                }
                .as_str(),
                180_000 + (i % 4) * 5_000,
                ts,
                HistorySource::Youtube,
                DeviceKind::Remote,
                if i % 4 == 0 {
                    format!("shared-yt-{}", i % 15)
                } else {
                    format!("yt-u-{i}")
                }
                .as_str(),
            );
            if i % 2 == 0 {
                yt.push(ev);
            } else {
                let mut sp_ev = ev;
                sp_ev.id = format!("syn-sp-{i}");
                sp_ev.source = HistorySource::Spotify;
                if i % 5 == 0 {
                    sp_ev.album = Some(format!("Album {track}"));
                    sp_ev.thumbnail_url = Some("https://img/x.jpg".into());
                }
                sp.push(sp_ev);
            }
            if i % 3 == 0 {
                locals.push(make_event(
                    &format!("loc-{i}"),
                    &format!("Track {track}"),
                    &format!("Artist {}", track % 5),
                    200_000,
                    ts + if i % 6 == 0 { 180_000 } else { 180_001 },
                    HistorySource::Local,
                    if i % 2 == 0 {
                        DeviceKind::Desktop
                    } else {
                        DeviceKind::Phone
                    },
                    "",
                ));
            }
        }

        let got_merged = merge_remote_history(&yt, &sp);
        let ref_merged = ref_merge_remote_history(&yt, &sp);
        assert_eq!(got_merged, ref_merged);

        let all_remotes: Vec<RemoteHistoryItem> = yt.into_iter().chain(sp).collect();
        let stats = aggregate_unified_stats(&locals, &all_remotes, 0, 0);

        // Verify local/remote ±180s overlap parity against brute-force check
        let ref_window_merged = ref_merge_remote_history(&all_remotes, &[]);
        let mut expected_events = locals.clone();
        for r in ref_window_merged {
            if !locals
                .iter()
                .any(|l| ref_items_match_for_dedup(l, &r, LOCAL_REMOTE_DEDUP_WINDOW_MS))
            {
                expected_events.push(r);
            }
        }
        sort_events_newest_first(&mut expected_events);
        assert_eq!(stats.total_plays as usize, expected_events.len());
        assert_eq!(
            stats.recent_plays,
            expected_events
                .into_iter()
                .take(MAX_RECENT_PLAYS)
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn large_history_merge_and_aggregate_scales_linearly() {
        let base_ts = 1_700_000_000_000u64;
        let count = 5_000u64;
        let mut yt = Vec::with_capacity(count as usize);
        let mut sp = Vec::with_capacity(count as usize);
        let mut locals = Vec::with_capacity((count / 2) as usize);

        for i in 0..count {
            let ts = base_ts + i * 240_000;
            yt.push(make_event(
                &format!("yt-{i}"),
                &format!("Song {} (Official Video)", i % 500),
                &format!("Band {} - Topic", i % 100),
                200_000,
                ts,
                HistorySource::Youtube,
                DeviceKind::Remote,
                &format!("yt-id-{i}"),
            ));
            sp.push(make_event(
                &format!("sp-{i}"),
                &format!("Song {}", i % 500),
                &format!("Band {}", i % 100),
                200_000,
                ts + 30_000, // overlaps yt within ±120s
                HistorySource::Spotify,
                DeviceKind::Remote,
                &format!("sp-id-{i}"),
            ));
            if i % 2 == 0 {
                locals.push(make_event(
                    &format!("loc-{i}"),
                    &format!("Song {}", i % 500),
                    &format!("Band {}", i % 100),
                    205_000,
                    ts + 60_000, // overlaps merged remote within ±180s
                    HistorySource::Local,
                    DeviceKind::Desktop,
                    "",
                ));
            }
        }

        let merged = merge_remote_history(&yt, &sp);
        assert_eq!(merged.len(), count as usize);

        let all_remotes: Vec<RemoteHistoryItem> = yt.into_iter().chain(sp).collect();
        let stats = aggregate_unified_stats(&locals, &all_remotes, 0, 0);
        assert_eq!(stats.total_plays, count as u32);
        assert_eq!(stats.desktop_plays, (count / 2) as u32);
        assert_eq!(stats.remote_plays, (count / 2) as u32);
        assert_eq!(stats.recent_plays.len(), MAX_RECENT_PLAYS);
        assert_eq!(stats.top_tracks.len(), MAX_TOP_ITEMS);
        assert_eq!(stats.top_artists.len(), MAX_TOP_ITEMS);
    }
}
