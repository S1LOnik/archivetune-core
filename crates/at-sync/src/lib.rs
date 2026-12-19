// ArchiveTune (2026)
// © Rukamori — github.com/rukamori
// GPL-3.0 License | Contributors: see git history

#![forbid(unsafe_code)]

//! Shared session queue CRDT, NTP-style clock offset estimator, and scheduled handoff planner.

pub mod clock;
pub mod crdt;
pub mod handoff;

pub use clock::{ClockSample, ClockSync};
pub use crdt::{OpId, QueueCrdt, QueueItem, QueueOp};
pub use handoff::{DEFAULT_HANDOFF_TOLERANCE_MS, ScheduledHandoffPlan, schedule_handoff};
