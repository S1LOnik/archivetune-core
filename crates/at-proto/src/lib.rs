// ArchiveTune (2026)
// © Rukamori — github.com/rukamori
// GPL-3.0 License | Contributors: see git history

#![forbid(unsafe_code)]

//! Single source of truth for ArchiveTune Connect v1 (100% wire-compatible with
//! `connectProtocol.ts` and `ConnectProtocol.kt`) and Connect v2 extensions.

pub mod helpers;
pub mod schema;
pub mod v1;
pub mod v2;

pub use helpers::*;
pub use schema::{export_json_schema, export_typescript_types};
pub use v1::*;
pub use v2::*;
