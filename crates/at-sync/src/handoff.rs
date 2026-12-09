use crate::clock::ClockSync;
use serde::{Deserialize, Serialize};

pub const DEFAULT_HANDOFF_TOLERANCE_MS: u64 = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledHandoffPlan {
    pub lead_ms: u64,
    pub target_server_time_ms: u64,
    pub target_sender_local_time_ms: u64,
    pub tolerance_ms: u64,
}

impl ScheduledHandoffPlan {
    pub fn target_receiver_local_time_ms(&self, receiver_clock: &ClockSync) -> u64 {
        receiver_clock.server_to_local_ms(self.target_server_time_ms)
    }

    pub fn within_tolerance(&self, actual_server_exec_ms: u64) -> bool {
        actual_server_exec_ms.abs_diff(self.target_server_time_ms) <= self.tolerance_ms
    }
}

pub fn schedule_handoff(
    now_local_ms: u64,
    sender_clock: &ClockSync,
    min_lead_ms: u64,
) -> ScheduledHandoffPlan {
    let rtt_margin = sender_clock.best_rtt_ms().unwrap_or(40).saturating_add(50);
    let lead_ms = min_lead_ms.max(rtt_margin);
    let target_sender_local_time_ms = now_local_ms.saturating_add(lead_ms);
    let target_server_time_ms = sender_clock.local_to_server_ms(target_sender_local_time_ms);
    ScheduledHandoffPlan {
        lead_ms,
        target_server_time_ms,
        target_sender_local_time_ms,
        tolerance_ms: DEFAULT_HANDOFF_TOLERANCE_MS,
    }
}
