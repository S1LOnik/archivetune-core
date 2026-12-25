# archivetune-core

Shared Rust workspace for ArchiveTune Desktop, Android and RPi Control Hub.

[Release notes](CHANGELOG.md) · [Описание модулей на русском](README_RU.md)

The workspace contains media processing (`at-core`), Connect messages (`at-proto`),
device pairing (`at-pair`), queue and clock synchronization (`at-sync`), and
SQLite storage (`at-cache`). Desktop uses `at-napi` and Android uses `at-uniffi`.

## Verify locally

Use stable Rust with rustfmt and Clippy. Build the native libraries separately
because the Rust parity tests enable NAPI test features to run without Node.js.

```sh
export RUSTFLAGS="-D warnings"
cargo fmt --all -- --check
cargo check --workspace --all-targets
cargo build -p at-napi -p at-uniffi
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```
