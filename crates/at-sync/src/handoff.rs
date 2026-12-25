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

use at_proto::HandoffPhase as Phase;
pub const MAX_LEASE_MS: u64 = 10_000;

#[derive(Debug, PartialEq, Eq)]
pub enum Effect {
    None,
    Ready,
    ScheduleSwitch(u64),
    ConfirmStarted,
    /// Revoke the target before restoring the source at the saved position.
    Revoke {
        restore_ms: Option<u64>,
    },
}

/// One instance per unique transfer ID. All times use the server clock.
pub struct Transaction {
    id: String,
    phase: Phase,
    start: u64,
    expiry: u64,
    resume: Option<u64>,
    switch_due: bool,
}

impl Transaction {
    pub fn prepare(
        id: String,
        now: u64,
        start: u64,
        expiry: u64,
        source_position_at_switch: Option<u64>,
    ) -> Option<Self> {
        if id.trim().is_empty() || now >= start || start >= expiry || expiry - now > MAX_LEASE_MS {
            return None;
        }
        Some(Self {
            id,
            phase: Phase::Prepare,
            start,
            expiry,
            resume: source_position_at_switch,
            switch_due: false,
        })
    }
    pub fn phase(&self) -> Phase {
        self.phase
    }
    pub fn user_paused(&mut self) {
        self.resume = None;
    }
    pub fn disconnect(&mut self, now: u64) -> Effect {
        match self.phase {
            Phase::Started | Phase::Rollback => Effect::None,
            phase => {
                self.phase = Phase::Rollback;
                Effect::Revoke {
                    restore_ms: if phase == Phase::Commit && (self.switch_due || now >= self.start)
                    {
                        self.resume
                    } else {
                        None
                    },
                }
            }
        }
    }
    pub fn tick(&mut self, now: u64) -> Effect {
        // A backwards clock adjustment cannot undo a scheduled switch.
        self.switch_due |= now >= self.start;
        if now >= self.expiry
            || (now >= self.start && matches!(self.phase, Phase::Prepare | Phase::Ready))
        {
            self.disconnect(now)
        } else {
            Effect::None
        }
    }
    pub fn receive(&mut self, id: &str, event: Phase, now: u64) -> Effect {
        let expiry = self.tick(now);
        if expiry != Effect::None || self.id != id {
            return expiry;
        }
        let effect = match (self.phase, event) {
            (_, Phase::Rollback) => return self.disconnect(now),
            (Phase::Prepare, Phase::Ready) => Effect::Ready,
            (Phase::Ready, Phase::Commit) => Effect::ScheduleSwitch(self.start),
            (Phase::Commit, Phase::Started) if self.switch_due => Effect::ConfirmStarted,
            _ => return Effect::None,
        };
        self.phase = event;
        effect
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn prepared() -> Transaction {
        Transaction::prepare("x".into(), 0, 100, 500, Some(123)).unwrap()
    }
    fn committed() -> Transaction {
        let mut t = prepared();
        assert_eq!(t.receive("x", Phase::Commit, 1), Effect::None);
        assert_eq!(t.receive("x", Phase::Ready, 2), Effect::Ready);
        assert_eq!(
            t.receive("x", Phase::Commit, 3),
            Effect::ScheduleSwitch(100)
        );
        t
    }
    #[test]
    fn confirmation_at_expiry_rolls_back_once() {
        let mut t = committed();
        assert_eq!(
            t.receive("x", Phase::Started, 500),
            Effect::Revoke {
                restore_ms: Some(123)
            }
        );
        assert_eq!(t.phase(), Phase::Rollback);
        assert_eq!(t.tick(500), Effect::None);
    }

    #[test]
    fn bounds_and_duplicate_messages() {
        assert!(Transaction::prepare("".into(), 0, 100, 500, None).is_none());
        assert!(Transaction::prepare("x".into(), 0, 100, MAX_LEASE_MS + 1, None).is_none());
        assert_eq!(prepared().tick(100), Effect::Revoke { restore_ms: None });
        let mut t = committed();
        assert_eq!(t.receive("x", Phase::Commit, 5), Effect::None);
        assert_eq!(
            t.receive("x", Phase::Rollback, 50),
            Effect::Revoke { restore_ms: None }
        );
        assert_eq!(t.disconnect(200), Effect::None);
    }
    #[test]
    fn dropped_started_and_late_retry() {
        let mut t = committed();
        assert_eq!(
            t.tick(500),
            Effect::Revoke {
                restore_ms: Some(123)
            }
        );
        assert_eq!(t.receive("x", Phase::Started, 501), Effect::None);
        assert_eq!(t.phase(), Phase::Rollback);
    }
    #[test]
    fn disconnect_and_pause() {
        assert_eq!(
            prepared().disconnect(1),
            Effect::Revoke { restore_ms: None }
        );
        assert_eq!(
            committed().disconnect(200),
            Effect::Revoke {
                restore_ms: Some(123)
            }
        );
        let mut t = committed();
        t.user_paused();
        assert_eq!(t.disconnect(200), Effect::Revoke { restore_ms: None });
    }
    #[test]
    fn matching_confirmation_only() {
        let mut t = committed();
        assert_eq!(t.receive("x", Phase::Started, 99), Effect::None);
        assert_eq!(t.receive("y", Phase::Started, 100), Effect::None);
        assert_eq!(t.receive("x", Phase::Started, 101), Effect::ConfirmStarted);
        assert_eq!(t.tick(600), Effect::None);
    }

    #[test]
    fn rollback_after_clock_correction_is_once_only() {
        let mut t = committed();
        assert_eq!(t.tick(100), Effect::None);
        assert_eq!(
            t.disconnect(99),
            Effect::Revoke {
                restore_ms: Some(123)
            }
        );
        assert_eq!(t.receive("x", Phase::Started, 101), Effect::None);
        assert_eq!(t.tick(500), Effect::None);
    }
    #[test]
    fn confirmation_at_expiry_is_too_late() {
        assert_eq!(
            committed().receive("x", Phase::Started, 500),
            Effect::Revoke {
                restore_ms: Some(123)
            }
        );
    }
}
