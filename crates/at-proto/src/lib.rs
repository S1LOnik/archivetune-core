// ArchiveTune (2026)
// © Rukamori — github.com/rukamori
// GPL-3.0 License | Contributors: see git history

//! Single source of truth for ArchiveTune Connect v1 (100% wire-compatible with
//! `connectProtocol.ts` and `ConnectProtocol.kt`) and Connect v2 extensions.

/// Shared native and wire contract. Independent of Connect negotiation and crate semver.
pub const CORE_CONTRACT_VERSION: u32 = 1;

pub mod helpers;
pub mod schema;
pub mod v1;
pub mod v2;

pub use helpers::*;
pub use schema::{export_json_schema, export_typescript_types};
pub use v1::*;
pub use v2::*;
