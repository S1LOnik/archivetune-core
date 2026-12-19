// ArchiveTune (2026)
// © Rukamori — github.com/rukamori
// GPL-3.0 License | Contributors: see git history

#![forbid(unsafe_code)]

//! Secure device pairing & transport crypto:
//! - SPAKE2 one-time PIN key exchange + key confirmation
//! - Noise_XX_25519_ChaChaPoly_BLAKE2s encrypted transport
//! - Device public key registry & revocation

pub mod noise;
pub mod registry;
pub mod spake;

pub use noise::{NoiseKeypair, NoiseSession, NoiseTransport, public_key_fingerprint};
pub use registry::{DeviceRegistry, TrustedDevice};
pub use spake::{Spake2Role, Spake2Session, confirm_mac, verify_confirm_mac};

#[derive(Debug, thiserror::Error)]
pub enum PairError {
    #[error("SPAKE2 protocol error: {0}")]
    Spake2(String),
    #[error("Noise protocol error: {0}")]
    Noise(#[from] snow::Error),
    #[error("Invalid key or MAC length")]
    InvalidLength,
    #[error("Key confirmation failed (wrong PIN or tampered transcript)")]
    ConfirmationFailed,
    #[error("Serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
    #[error("Device is unknown or revoked: {0}")]
    UntrustedDevice(String),
}
