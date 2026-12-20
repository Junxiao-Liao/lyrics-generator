use crate::api_keys::ResolvedApiKey;
use crate::audio_api::{StreamEvent, StreamEventHandler, TranscriptionContext};
use crate::http::{
    endpoint_url, ensure_operation_not_cancelled, execute_async_with_retries, run_streaming_future,
    streaming_client,
};
use crate::sse_stream::read_response_body_cancellable;
use anyhow::{bail, Context, Result};
use lyrics_audio::audio_preparation::PreparedAudio;
use lyrics_core::api_provider::ApiProviderProfile;
use lyrics_core::song_queue::{GenerationTranscriptBlockKind, SongGenerationHints};
use lyrics_core::synced_lyrics::{
    extract_lrc_payload, format_lrc, parse_lrc, SyncedLyricLine, SyncedLyrics,
};
use serde::Deserialize;
use std::sync::atomic::AtomicBool;

pub fn transcribe_with_transcription_api<'stream>(
    profile: &ApiProviderProfile,
    api_key: Option<&ResolvedApiKey>,
    prepared_audio: &PreparedAudio,
    transcription_context: TranscriptionContext<'_>,
    cancellation: Option<&AtomicBool>,
    on_event: Option<&'stream mut StreamEventHandler<'stream>>,
) -> Result<SyncedLyrics> {
    let generation_hints = transcription_context.generation_hints;
    ensure_operation_not_cancelled(cancellation)?;
    let client = streaming_client(profile.request_timeout_seconds)?;
    let endpoint = endpoint_url(&profile.base_url, "audio/transcriptions")?;
    let api_key_value = api_key.map(|key| key.secret.clone());
    let response_body = run_streaming_future(async move {
        let response = execute_async_with_retries(cancellation, || {
            build_transcription_request(
                &client,
                endpoint.clone(),
                profile,
                prepared_audio,
                TranscriptionRequestOptions {
                    api_key: api_key_value.as_deref(),
                    generation_hints,
                    response_format: "verbose_json",
                    include_timestamp_granularities: true,
                },
            )
        })
        .await?;
        ensure_operation_not_cancelled(cancellation)?;
        let status = response.status();
        let body = read_response_body_cancellable(response, cancellation).await?;
        if status.is_success() {
            return Ok(body);
        }
        if matches!(status.as_u16(), 400 | 422) {
            let error_body = String::from_utf8_lossy(&body);
            if verbose_json_rejection(&error_body) {
                let fallback_response = execute_async_with_retries(cancellation, || {
                    build_transcription_request(
                        &client,
                        endpoint.clone(),
                        profile,
                        prepared_audio,
                        TranscriptionRequestOptions {
                            api_key: api_key_value.as_deref(),
                            generation_hints,
                            response_format: "json",
                            include_timestamp_granularities: false,
                        },
                    )
                })
                .await?;
                ensure_operation_not_cancelled(cancellation)?;
                let fallback_status = fallback_response.status();
                let fallback_body =
                    read_response_body_cancellable(fallback_response, cancellation).await?;
                if fallback_status.is_success() {
                    return Ok(fallback_body);
                }
                bail!(
                    "audio transcription json fallback failed with HTTP {fallback_status}: {}",
                    String::from_utf8_lossy(&fallback_body)
                        .chars()
                        .take(600)
                        .collect::<String>()
                );
            }
        }
        bail!(
            "audio transcription failed with HTTP {status}: {}",
            String::from_utf8_lossy(&body)
                .chars()
                .take(600)
                .collect::<String>()
        );
    })??;
    let lyrics = parse_transcription_response(&response_body)?;
    if let Some(callback) = on_event {
        let formatted = format_lrc(&lyrics, None);
        callback(StreamEvent::TranscriptChunk {
            clip_index: None,
            kind: GenerationTranscriptBlockKind::FormattedTranscriptionFallback,
            reasoning_summary: false,
            text: &formatted,
        });
        callback(StreamEvent::PartialLyricsDelta(&formatted));
    }
    Ok(lyrics)
}

struct TranscriptionRequestOptions<'a> {
    api_key: Option<&'a str>,
    generation_hints: Option<&'a SongGenerationHints>,
    response_format: &'static str,
    include_timestamp_granularities: bool,
}

fn build_transcription_request(
    client: &reqwest::Client,
    endpoint: reqwest::Url,
    profile: &ApiProviderProfile,
    prepared_audio: &PreparedAudio,
    options: TranscriptionRequestOptions<'_>,
) -> reqwest::RequestBuilder {
    let file_part = reqwest::multipart::Part::bytes(prepared_audio.bytes.clone())
        .file_name(prepared_audio.file_name.clone())
        .mime_str(&prepared_audio.mime_type)
        .unwrap_or_else(|_| reqwest::multipart::Part::bytes(Vec::new()));
    let mut form = reqwest::multipart::Form::new()
        .part("file", file_part)
        .text("model", profile.selected_model_id.clone())
        .text("response_format", options.response_format);
    if options.include_timestamp_granularities {
        form = form.text("timestamp_granularities[]", "segment");
    }
    if let Some(hints) = options.generation_hints {
        if let Some(language) = hints.language_hint.iso_639_1_code() {
            form = form.text("language", language);
        }
        if let Some(prompt) = transcription_prompt_hint(hints) {
            form = form.text("prompt", prompt);
        }
    }
    let mut request = client.post(endpoint).multipart(form);
    if let Some(api_key) = options.api_key {
        request = request.bearer_auth(api_key);
    }
    request
}

fn transcription_prompt_hint(hints: &SongGenerationHints) -> Option<String> {
    let language_requirement = hints.language_hint.output_requirement_instruction();
    let reference_lyrics = hints
        .reference_lyrics
        .as_deref()
        .map(str::trim)
        .filter(|lyrics| !lyrics.is_empty())
        .unwrap_or_default();
    let prompt = match (language_requirement, reference_lyrics.is_empty()) {
        (None, true) => String::new(),
        (None, false) => reference_lyrics.to_string(),
        (Some(requirement), true) => format!("Output requirement: {requirement}"),
        (Some(requirement), false) => {
            format!("Output requirement: {requirement}\n{reference_lyrics}")
        }
    };
    (!prompt.is_empty()).then(|| prompt.chars().take(1_000).collect())
}

fn verbose_json_rejection(error_body: &str) -> bool {
    let lowercased = error_body.to_ascii_lowercase();
    lowercased.contains("verbose_json")
        || lowercased.contains("response_format")
        || lowercased.contains("timestamp_granularit")
}

fn parse_transcription_response(bytes: &[u8]) -> Result<SyncedLyrics> {
    let body: TranscriptionResponse =
        serde_json::from_slice(bytes).context("failed to parse audio transcription response")?;
    if !body.segments.is_empty() {
        return Ok(SyncedLyrics {
            detected_language: body.language.clone(),
            lines: body
                .segments
                .into_iter()
                .map(|segment| SyncedLyricLine {
                    id: uuid::Uuid::new_v4(),
                    start_milliseconds: (segment.start * 1000.0).round().max(0.0) as u64,
                    end_milliseconds: Some((segment.end * 1000.0).round().max(0.0) as u64),
                    text: segment.text.trim().to_string(),
                })
                .filter(|line| !line.text.is_empty())
                .collect(),
        });
    }
    if let Some(text) = body.text {
        if let Some(payload) = extract_lrc_payload(&text) {
            let mut lyrics =
                parse_lrc(&payload).context("transcription response LRC could not be parsed")?;
            lyrics.detected_language = body.language;
            return Ok(lyrics);
        }
    }
    bail!("transcription response did not include timestamped segments; timestamps are unavailable from this model")
}

#[derive(Deserialize)]
struct TranscriptionResponse {
    text: Option<String>,
    language: Option<String>,
    #[serde(default)]
    segments: Vec<TranscriptionSegment>,
}

#[derive(Deserialize)]
struct TranscriptionSegment {
    start: f64,
    end: f64,
    text: String,
}
