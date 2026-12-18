# Lyrics Generator

Cross-platform GPUI desktop application that transcribes vocals from existing audio files into timestamped synced lyrics, lets you review and refine them with follow-up model requests, plays the song beside the lyrics, and embeds the finished lyrics directly into audio metadata.

## Use

```sh
cargo run -p lyrics-generator
```

On first launch, configure an audio-capable API provider and test the connection. Supported protocol shapes are OpenAI-compatible multimodal chat audio, Google Gemini, and OpenAI-compatible audio transcription endpoints such as Whisper-compatible servers. Add one file, many files, or a folder to the batch workspace, then generate, edit, refine, play back, and embed lyrics.

Embedding can update files in place with atomic writes and optional backups, or write copies to a chosen output directory. `.lrc` sidecars can also be written. API keys are stored in the operating-system keychain; audio is sent only to the configured provider endpoint. HTTPS is required except for loopback/local development servers. Placing a `portable` marker file next to the executable keeps application data under `<exe-dir>/data/`; otherwise platform data directories are used.

The app checks GitHub Releases for updates. Portable builds apply verified replacements on restart; installer builds open the appropriate downloaded installer.

## Architecture

- `crates/core`: pure synced-lyrics, queue, provider, metadata, refinement, and update domain types
- `crates/audio`: audio inspection, upload preparation/transcoding, playback, atomic lyric embedding
- `crates/storage`: application paths, settings, keychain secrets, localization, rotating diagnostic logs
- `crates/runtime`: provider HTTP protocols, model discovery/testing, batch workers, updater
- `crates/app`: GPUI desktop interface and platform application resources

## Verify

```sh
cargo fmt --all -- --check
cargo check --workspace --locked
cargo clippy --workspace --all-targets --locked --no-deps -- -D warnings
cargo test -p lyrics_runtime --test end_to_end --locked
```

Use current stable Rust; GPUI tracks the latest stable toolchain.
