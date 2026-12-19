# Changelog

## 0.12.1

- Reject overflowing CUE and lyric timestamps, malformed Base64 padding and invalid byte ranges. Preserve Unicode boundaries when parsing lyrics.
- Validate device IDs and public keys when restoring pairing records. Omit private keys from Rust and UniFFI debug output.
- Ignore impossible clock samples, enforce the saved sample window and prevent extreme remote Lamport timestamps from exhausting local counters.
- Roll back SQLite stats batches on out-of-range values and make cache eviction deterministic when access times tie.
- Clamp playback positions to the signed NAPI range and retain the 0.12.0 acoustic audit binding fix.
