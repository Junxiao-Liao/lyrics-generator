use crate::api_keys::ResolvedApiKey;
use crate::audio_api::StreamChunkHandler;
use crate::http::{
    endpoint_url, ensure_operation_not_cancelled, execute_async_with_retries, run_streaming_future,
    streaming_client,
};
use crate::sse_stream::read_response_body_cancellable;
use anyhow::{bail, Context, Result};
use lyrics_audio::audio_preparation::PreparedAudio;
use lyrics_core::api_provider::ApiProviderProfile;
use lyrics_core::synced_lyrics::{
    extract_lrc_payload, format_lrc, parse_lrc, SyncedLyricLine, SyncedLyrics,
};
use serde::Deserialize;
use std::sync::atomic::AtomicBool;

pub fn transcribe_with_transcription_api<'stream>(
    profile: &ApiProviderProfile,
    api_key: Option<&ResolvedApiKey>,
    prepared_audio: &PreparedAudio,
    cancellation: Option<&AtomicBool>,
    on_chunk: Option<&'stream mut StreamChunkHandler<'stream>>,
) -> Result<SyncedLyrics> {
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
                api_key_value.as_deref(),
                "verbose_json",
                true,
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
                        api_key_value.as_deref(),
                        "json",
                        false,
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
    if let Some(callback) = on_chunk {
        callback(&format_lrc(&lyrics, None));
    }
    Ok(lyrics)
}

fn build_transcription_request(
    client: &reqwest::Client,
    endpoint: reqwest::Url,
    profile: &ApiProviderProfile,
    prepared_audio: &PreparedAudio,
    api_key: Option<&str>,
    response_format: &'static str,
    include_timestamp_granularities: bool,
) -> reqwest::RequestBuilder {
    let file_part = reqwest::multipart::Part::bytes(prepared_audio.bytes.clone())
        .file_name(prepared_audio.file_name.clone())
        .mime_str(&prepared_audio.mime_type)
        .unwrap_or_else(|_| reqwest::multipart::Part::bytes(Vec::new()));
    let mut form = reqwest::multipart::Form::new()
        .part("file", file_part)
        .text("model", profile.selected_model_id.clone())
        .text("response_format", response_format);
    if include_timestamp_granularities {
        form = form.text("timestamp_granularities[]", "segment");
    }
    let mut request = client.post(endpoint).multipart(form);
    if let Some(api_key) = api_key {
        request = request.bearer_auth(api_key);
    }
    request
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
