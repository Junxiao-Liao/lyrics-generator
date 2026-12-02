# Lyrics Generator

Cross-platform GPUI desktop application that imports an instrumental song, analyzes its musical structure locally, generates rhythmically aligned lyrics, synthesizes a fallback vocal, and exports the isolated vocal, final mix, LRC files, alignment JSON, and singing metadata.

## Run

```sh
cargo run -p lyrics-generator
```

The application is local-first and works offline without model downloads through its deterministic generator and fallback vocal renderer. Hugging Face packages can be searched, inspected, downloaded, and selected from the Models tab. A compatible downloaded GGUF lyric model is used when `llama-cli` is available; set `LYRICS_LLAMA_CLI` if the executable is not on `PATH`. Downloaded files are stored under `~/.cache/lyrics-generator-models`; generated artifacts default to `~/lyrics-generator-output`.

## Architecture

- `crates/core`: canonical musical/lyric IR, constrained lyric generation, vocal-score planning, validation, LRC export
- `crates/audio`: decoding, deterministic MIR analysis, fallback vocal synthesis, mixing, WAV export
- `crates/model_hub`: Hugging Face metadata, role compatibility, licenses, resumable downloads
- `crates/runtime`: end-to-end orchestration, background jobs, JSON sidecar contract, hardware detection
- `crates/project`: versioned project files and English/Simplified Chinese UI strings
- `crates/app`: GPUI desktop interface

## Verification

Local development should use `cargo check --workspace`. End-to-end execution is intentionally performed in GitHub Actions across Linux, macOS, and Windows.

GPUI 0.2.2 currently requires `libc` 0.2.189 because newer libc releases removed the deprecated Linux `ENOATTR` alias used by one of GPUI's transitive dependencies.
