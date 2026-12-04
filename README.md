# Lyrics Generator

Cross-platform GPUI desktop application that imports an instrumental song, analyzes its musical structure locally, generates rhythmically aligned lyrics, synthesizes a fallback vocal, and exports the isolated vocal, final mix, LRC files, alignment JSON, and singing metadata.

## Run

```sh
cargo run -p lyrics-generator
```

The application is local-first and works offline without model downloads through its deterministic generator and fallback vocal renderer. Hugging Face packages can be searched, inspected, downloaded, and selected from the Models view. A compatible downloaded GGUF lyric model is used when `llama-cli` is available; set `LYRICS_LLAMA_CLI` or choose the executable in the Models view if it is not on `PATH`. Settings, machine state, models, cache, and logs follow platform directory conventions and can be inspected from Settings → Storage & directories; renders are written to the working-render cache and exported explicitly. Placing a `portable` marker file next to the executable keeps every byte under `<exe-dir>/data/` instead.

Cloud lyric-generation models can be used through any OpenAI-compatible chat completion endpoint. The Models tab provides presets for Hugging Face Inference Providers, OpenAI, OpenRouter, Groq, Together, and DeepSeek, plus custom endpoints. Use **Search cloud models** to restrict Hugging Face results to warm text-generation models served by Inference Providers. API keys are masked, kept only in memory, and never saved in project files; when the key field is empty the runtime tries provider variables such as `HF_TOKEN`, `OPENAI_API_KEY`, `OPENROUTER_API_KEY`, `GROQ_API_KEY`, `TOGETHER_API_KEY`, `DEEPSEEK_API_KEY`, or the generic `LYRICS_CLOUD_API_KEY`. Audio remains local; only musical metadata and lyric constraints are sent to the configured endpoint. Cloud API support currently applies to lyric generation, while singing rendering remains local.

## Architecture

- `crates/core`: canonical musical/lyric IR, constrained lyric generation, vocal-score planning, validation, LRC export
- `crates/audio`: decoding, deterministic MIR analysis, fallback vocal synthesis, mixing, WAV export
- `crates/model_hub`: Hugging Face metadata, inference discovery, role compatibility, licenses, resumable downloads
- `crates/runtime`: end-to-end orchestration, background jobs, local/cloud lyric model invocation, JSON sidecar contract, hardware detection
- `crates/project`: versioned project files, cross-platform storage paths, persistent settings/state, keychain secrets, and English/Simplified Chinese UI strings
- `crates/app`: GPUI desktop interface

## Verification

Local development should use `cargo check --workspace`. End-to-end execution is intentionally performed in GitHub Actions across Linux, macOS, and Windows.

GPUI 0.2.2 currently requires `libc` 0.2.189 because newer libc releases removed the deprecated Linux `ENOATTR` alias used by one of GPUI's transitive dependencies.
