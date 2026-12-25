//! Version 1 charges the full selected size, including reusable files, to the pack.
//! Only missing files consume additional disk space.
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rules {
    pub version: u32,
    pub target_minutes: u32,
    pub byte_cap: u64,
    pub allow_explicit: bool,
    pub favorites_only: bool,
}
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Track {
    pub rank: u32,
    pub id: String,
    pub quality: String,
    pub duration_ms: u64,
    pub bytes: u64,
    pub explicit: bool,
    pub favorite: bool,
    pub available: bool,
}
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    Invalid,
    Unavailable,
    Filtered,
    Duplicate,
    TargetReached,
    ByteCap,
    Reuse,
    Pending,
    Download,
}
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Decision {
    pub track: Track,
    pub reason: Reason,
}
#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(tag = "type", rename = "offline_plan")]
pub struct Plan {
    pub version: u32,
    pub target_minutes: u32,
    pub byte_cap: u64,
    pub duration_ms: u64,
    pub ready_ms: u64,
    pub bytes: u64,
    pub download_bytes: u64,
    pub decisions: Vec<Decision>,
}
/// Inventory keys identify the rendition, including its verified or requested size.
pub type Inventory = BTreeSet<(String, String, u64)>;

pub fn plan(
    r: &Rules,
    mut tracks: Vec<Track>,
    verified: &Inventory,
    queued: &Inventory,
) -> Result<Plan, &'static str> {
    if r.version != 1 {
        return Err("Unsupported offline rule version");
    }
    tracks.sort_unstable();
    let mut seen = BTreeSet::new();
    let mut p = Plan {
        version: r.version,
        target_minutes: r.target_minutes,
        byte_cap: r.byte_cap,
        decisions: Vec::with_capacity(tracks.len()),
        ..Plan::default()
    };
    for track in tracks {
        let reason = if track.id.trim().is_empty()
            || track.quality.trim().is_empty()
            || track.duration_ms == 0
            || track.bytes == 0
        {
            Reason::Invalid
        } else if !track.available {
            Reason::Unavailable
        } else if (r.favorites_only && !track.favorite) || (!r.allow_explicit && track.explicit) {
            Reason::Filtered
        } else if seen.contains(&track.id) {
            Reason::Duplicate
        } else if p.duration_ms >= u64::from(r.target_minutes) * 60_000 {
            Reason::TargetReached
        } else if track.bytes > r.byte_cap - p.bytes {
            Reason::ByteCap
        } else {
            p.duration_ms = p.duration_ms.saturating_add(track.duration_ms);
            p.bytes += track.bytes;
            let key = (track.id.clone(), track.quality.clone(), track.bytes);
            let reason = if verified.contains(&key) {
                p.ready_ms = p.ready_ms.saturating_add(track.duration_ms);
                Reason::Reuse
            } else if queued.contains(&key) {
                Reason::Pending
            } else {
                p.download_bytes += track.bytes;
                Reason::Download
            };
            seen.insert(key.0);
            reason
        };
        p.decisions.push(Decision { track, reason });
    }
    Ok(p)
}
#[cfg(test)]
mod tests {
    use super::*;
    fn rules() -> Rules {
        Rules {
            version: 1,
            target_minutes: 45,
            byte_cap: 500 << 20,
            allow_explicit: false,
            favorites_only: true,
        }
    }
    fn song(id: &str) -> Track {
        Track {
            rank: 1,
            id: id.into(),
            quality: "high".into(),
            duration_ms: 15 * 60000,
            bytes: 150 << 20,
            explicit: false,
            favorite: true,
            available: true,
        }
    }
    #[test]
    fn exact_cap_reuses_verified_track_before_queue() {
        let t = song("Кино");
        let inv = Inventory::from([(t.id.clone(), t.quality.clone(), t.bytes)]);
        let r = Rules {
            byte_cap: t.bytes,
            ..rules()
        };
        let p = plan(&r, vec![t, song("Я")], &inv, &inv).unwrap();
        assert_eq!(p.decisions[0].reason, Reason::Reuse);
        assert_eq!(p.decisions[1].reason, Reason::ByteCap);
        assert_eq!(p.bytes, r.byte_cap);
        assert_eq!(p.download_bytes, 0);
    }

    #[test]
    fn stable_and_bounded() {
        let mut tracks = vec![song("d"), song("b"), song("a"), song("c"), song("b")];
        tracks.push(Track {
            bytes: 501 << 20,
            ..song("0")
        });
        let empty = Inventory::new();
        let p = plan(&rules(), tracks.clone(), &empty, &empty).unwrap();
        tracks.reverse();
        assert_eq!(p, plan(&rules(), tracks, &empty, &empty).unwrap());
        assert_eq!(p.duration_ms, 45 * 60000);
        assert_eq!(p.bytes, 450 << 20);
        assert_eq!(p.decisions[0].reason, Reason::ByteCap);
        assert_eq!(p.decisions[3].reason, Reason::Duplicate);
        assert_eq!(p.decisions[5].reason, Reason::TargetReached);
    }
    #[test]
    fn replay_and_quality_change() {
        let t = song("a");
        let inv = Inventory::from([(t.id.clone(), t.quality.clone(), t.bytes)]);
        let empty = Inventory::new();
        let run = |t, v, q| plan(&rules(), vec![t], v, q).unwrap();
        assert_eq!(run(t.clone(), &empty, &inv).download_bytes, 0);
        let p = run(t.clone(), &inv, &empty);
        assert_eq!(p.download_bytes, 0);
        assert_eq!(p.ready_ms, t.duration_ms);
        assert_eq!(
            run(
                Track {
                    quality: "low".into(),
                    ..t.clone()
                },
                &inv,
                &empty
            )
            .download_bytes,
            t.bytes
        );
    }
    #[test]
    fn filters_and_version() {
        let mut r = rules();
        let e = Inventory::new();
        let p = plan(
            &r,
            vec![
                Track {
                    explicit: true,
                    ..song("a")
                },
                Track {
                    favorite: false,
                    ..song("b")
                },
            ],
            &e,
            &e,
        )
        .unwrap();
        assert!(p.decisions.iter().all(|d| d.reason == Reason::Filtered));
        r.version = 2;
        assert!(plan(&r, vec![], &e, &e).is_err());
    }
    #[test]
    fn exact_cap_verified_beats_queued_and_zero_target_stops() {
        let r = Rules {
            byte_cap: u64::MAX,
            ..rules()
        };
        let a = Track {
            bytes: u64::MAX,
            ..song("a")
        };
        let inv = Inventory::from([(a.id.clone(), a.quality.clone(), a.bytes)]);
        let p = plan(&r, vec![a, song("b")], &inv, &inv).unwrap();
        assert_eq!(p.bytes, u64::MAX);
        assert_eq!(p.ready_ms, p.duration_ms);
        assert_eq!(p.download_bytes, 0);
        assert_eq!(p.decisions[0].reason, Reason::Reuse);
        assert_eq!(p.decisions[1].reason, Reason::ByteCap);
        let empty = plan(
            &Rules {
                target_minutes: 0,
                ..r
            },
            vec![song("a")],
            &inv,
            &inv,
        )
        .unwrap();
        assert_eq!(empty.decisions[0].reason, Reason::TargetReached);
        assert_eq!(empty.bytes, 0);
    }
}

#[test]
fn plan_serializes_as_a_connect_frame() {
    let frame = serde_json::to_value(Plan::default()).unwrap();
    assert_eq!(frame["type"], "offline_plan");
    assert_eq!(frame["readyMs"], 0);
    assert_eq!(
        serde_json::from_value::<Plan>(frame).unwrap(),
        Plan::default()
    );
}
