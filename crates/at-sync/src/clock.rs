use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClockSample {
    pub offset_ms: i64,
    pub rtt_ms: u64,
    pub measured_at_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(from = "ClockSnapshot")]
pub struct ClockSync {
    max_samples: usize,
    samples: VecDeque<ClockSample>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClockSnapshot {
    max_samples: usize,
    samples: VecDeque<ClockSample>,
}

const MAX_CLOCK_SAMPLES: usize = 1024;

impl From<ClockSnapshot> for ClockSync {
    fn from(mut snapshot: ClockSnapshot) -> Self {
        let max_samples = snapshot.max_samples.clamp(1, MAX_CLOCK_SAMPLES);
        snapshot
            .samples
            .drain(..snapshot.samples.len().saturating_sub(max_samples));
        Self {
            max_samples,
            samples: snapshot.samples,
        }
    }
}

impl Default for ClockSync {
    fn default() -> Self {
        Self::new(8)
    }
}

impl ClockSync {
    pub fn new(max_samples: usize) -> Self {
        Self {
            max_samples: max_samples.clamp(1, MAX_CLOCK_SAMPLES),
            samples: VecDeque::new(),
        }
    }

    pub fn record_ping_pong(
        &mut self,
        t1_client_sent_ms: u64,
        t2_server_recv_ms: u64,
        t3_server_sent_ms: u64,
        t4_client_recv_ms: u64,
    ) -> ClockSample {
        let total_elapsed = t4_client_recv_ms.saturating_sub(t1_client_sent_ms);
        let server_proc = t3_server_sent_ms.saturating_sub(t2_server_recv_ms);
        // A reversed clock or impossible processing interval must never win as zero RTT.
        if t4_client_recv_ms < t1_client_sent_ms
            || t3_server_sent_ms < t2_server_recv_ms
            || server_proc > total_elapsed
        {
            return ClockSample {
                offset_ms: self.estimated_offset_ms(),
                rtt_ms: u64::MAX,
                measured_at_ms: t4_client_recv_ms,
            };
        }
        let rtt_ms = total_elapsed - server_proc;

        let offset_i128 = ((t2_server_recv_ms as i128 - t1_client_sent_ms as i128)
            + (t3_server_sent_ms as i128 - t4_client_recv_ms as i128))
            / 2;
        let sample = ClockSample {
            offset_ms: offset_i128.clamp(i64::MIN as i128, i64::MAX as i128) as i64,
            rtt_ms,
            measured_at_ms: t4_client_recv_ms,
        };

        if self.samples.len() >= self.max_samples {
            self.samples.pop_front();
        }
        self.samples.push_back(sample);
        sample
    }

    pub fn record_ws_pong(
        &mut self,
        client_sent_at_ms: u64,
        server_time_ms: u64,
        client_recv_at_ms: u64,
    ) -> ClockSample {
        self.record_ping_pong(
            client_sent_at_ms,
            server_time_ms,
            server_time_ms,
            client_recv_at_ms,
        )
    }

    /// Returns the offset from the minimum-RTT sample (best NTP estimate).
    pub fn estimated_offset_ms(&self) -> i64 {
        self.samples
            .iter()
            .rev()
            .min_by_key(|s| s.rtt_ms)
            .map(|s| s.offset_ms)
            .unwrap_or(0)
    }

    pub fn best_rtt_ms(&self) -> Option<u64> {
        self.samples.iter().map(|s| s.rtt_ms).min()
    }

    pub fn sample_count(&self) -> usize {
        self.samples.len()
    }

    pub fn local_to_server_ms(&self, local_ms: u64) -> u64 {
        (local_ms as i128 + self.estimated_offset_ms() as i128).clamp(0, u64::MAX as i128) as u64
    }

    pub fn server_to_local_ms(&self, server_ms: u64) -> u64 {
        (server_ms as i128 - self.estimated_offset_ms() as i128).clamp(0, u64::MAX as i128) as u64
    }
}

#[test]
fn server_clock_saturates() {
    let mut clock = ClockSync::default();
    clock.record_ws_pong(0, 100, 0);
    assert_eq!(clock.local_to_server_ms(u64::MAX), u64::MAX);
    assert_eq!(clock.server_to_local_ms(1), 0);
}

#[test]
fn clock_snapshot_clamps_max_samples() {
    let mut clock: ClockSync =
        serde_json::from_str(&format!(r#"{{"maxSamples":{},"samples":[]}}"#, usize::MAX)).unwrap();
    for i in 0..1100u64 {
        clock.record_ws_pong(i, i + 10, i + 2);
    }
    assert_eq!(clock.sample_count(), MAX_CLOCK_SAMPLES);
}
