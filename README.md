# Lyrics Generator

Cross-platform GPUI desktop application that transcribes vocals from existing audio files into timestamped synced lyrics, plays the song beside the lyrics, supports live AI refinement, and exports embedded lyrics and `.lrc` sidecars.

## Use

```sh
cargo run -p lyrics-generator
```

On first launch the app opens **Models & API**. Configure an audio-capable provider, save its API key, fetch or enter an audio model, and test the connection. Supported protocol shapes are OpenAI-compatible multimodal chat audio, Google Gemini, and OpenAI-compatible audio transcription endpoints such as Whisper-compatible servers.

The Workspace has four steps:

1. **Import** audio files or folders by drag-and-drop or file picker.
2. **Generate** lyrics while watching model reasoning and output stream live; optionally guide generation with curated output language/script presets, track metadata, reference lyrics, and timestamp alignment controls; stop one song or the whole batch at any time and optionally salvage valid partial lyrics.
3. **Adjust** lyrics beside synchronized audio playback, edit lines and timestamps, shift all or later lines by custom offsets, tap-stamp lines during playback, and use streaming follow-up refinement when the model supports it.
4. **Export** embedded lyrics, `.lrc` files, or both. Embedding can update files in place with atomic writes and optional `.bak` backups, or write copies to a chosen output directory using a configurable filename pattern.

API keys are stored in the operating-system keychain when available, with automatic fallback to an XChaCha20-Poly1305 encrypted local vault. Session-only keys never touch disk. Keys are never written to settings or logs. Audio is sent only to the configured provider endpoint; API keys are never sent over insecure HTTP, and loopback endpoints are supported for local development servers. Placing a `portable` marker file next to the executable keeps application data under `<exe-dir>/data/`; otherwise platform data directories are used.

The app checks GitHub Releases for updates. Portable builds apply verified replacements on restart; installer builds open the appropriate downloaded installer.

## Architecture

- `crates/core`: pure synced-lyrics, queue, provider, metadata, refinement, and update domain types
- `crates/audio`: audio inspection, upload preparation/transcoding, activity/chunk analysis, playback, atomic lyric export
- `crates/storage`: application paths, settings, encrypted/keychain secrets, localization, rotating diagnostic logs
- `crates/runtime`: provider HTTP streaming protocols, model discovery/testing, batch workers, updater
- `crates/app`: GPUI desktop interface and platform application resources

## Verify

```sh
cargo fmt --all -- --check
cargo check --workspace --locked
cargo clippy --workspace --all-targets --locked --no-deps -- -D warnings
cargo test --workspace --locked
```

Use current stable Rust; GPUI tracks the latest stable toolchain.
