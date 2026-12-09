# archivetune-core

Общее Rust-ядро (Cargo workspace) для **ArchiveTune Desktop**, **ArchiveTune Android** и **RPi Control Hub**.

## Структура workspace

- `crates/at-core` — чистые Rust-модули без привязки к JNI: сопоставление треков (`track_matching`), парсеры текстов (`ttml_parser`, `qrc_parser`, `lyrics_parser`, `embedded_lyrics`, `lyrics_export_lrc`), аудио-теги и плейлисты (`audio_tags`, `cue_pls_parser`, `playlist_dedup`), романизация (`romanization`), криптография/хеширование кэша и HTTP Range (`cache_crypto`, `http_range_sync`), DSP/AutoMix (`tempo`, `spectrum`, `waveform_peaks`, `planner`, `dsp_filters`, `audio_dsp_eq`, `audio_codec_pcm`, `playback_dynamics`, `stream_selector`).
- `crates/at-proto` — единый источник правды для протокола Connect v1 (100% wire-совместимость с `connectProtocol.ts` и `ConnectProtocol.kt`) и расширений Connect v2 (`Capabilities`, `Endpoint` и happy-eyeballs ранжирование `rank_endpoints`, `ClipSyncMessage`, `ScheduledHandoffMessage`, метаданные `GET /v2/cache/{atid}`), а также экспорт TypeScript-типов и JSON Schema.
- `crates/at-pair` — безопасное сопряжение и шифрование транспорта: одноразовый обмен ключами по PIN (SPAKE2 + подтверждение MAC), сессия и транспорт Noise XX (`snow`), а также реестр и отзыв ключей устройств (`DeviceRegistry`).
- `crates/at-sync` — общая очередь воспроизведения и синхронизация часов: идемпотентный CRDT-лог операций (`QueueCrdt`: `insert`/`move`/`remove` по `itemId` + часы Лампорта + детерминированный tie-breaking), NTP-подобная оценка смещения часов (`ClockSync`) и расчёт запланированного handoff (`schedule_handoff`, допуск `±20ms`).
- `crates/at-cache` — единое SQLite-хранилище (`rusqlite`, bundled) для истории прослушиваний и LWW-слияния статистики (`merge_stats_events`), курсоров пиров и индекса LAN-кэша с LRU-вытеснением (`evict_lru`).
- `crates/at-napi` — `napi-rs` биндинги для Node/Electron (ArchiveTune Desktop).
- `crates/at-uniffi` — `uniffi` биндинги для Kotlin/Android (ArchiveTune Android).

## Проверка

```bash
RUSTFLAGS="-D warnings" cargo test --workspace
```
