use crate::api_keys::ResolvedApiKey;
use crate::http::{
    blocking_client, endpoint_url, ensure_operation_not_cancelled, execute_with_retries,
    expect_success,
};
use anyhow::{bail, Context, Result};
use lyrics_audio::audio_preparation::PreparedAudio;
use lyrics_core::api_provider::ApiProviderProfile;
use lyrics_core::synced_lyrics::{extract_lrc_payload, parse_lrc, SyncedLyricLine, SyncedLyrics};
use serde::Deserialize;
use std::sync::atomic::AtomicBool;

pub fn transcribe_with_transcription_api(
    profile: &ApiProviderProfile,
    api_key: Option<&ResolvedApiKey>,
    prepared_audio: &PreparedAudio,
    cancellation: Option<&AtomicBool>,
) -> Result<SyncedLyrics> {
    ensure_operation_not_cancelled(cancellation)?;
    let client = blocking_client(profile.request_timeout_seconds)?;
    let endpoint = endpoint_url(&profile.base_url, "audio/transcriptions")?;
    let api_key_value = api_key.map(|key| key.secret.clone());
    let response = execute_with_retries(|| {
        build_transcription_request(
            &client,
            endpoint.clone(),
            profile,
            prepared_audio,
            api_key_value.as_deref(),
            "verbose_json",
            true,
        )
    })?;
    ensure_operation_not_cancelled(cancellation)?;
    if response.status().is_success() {
        return parse_transcription_response(response);
    }
    let status = response.status();
    if matches!(status.as_u16(), 400 | 422) {
        let error_body = response.text().unwrap_or_default();
        if verbose_json_rejection(&error_body) {
            let fallback_response = execute_with_retries(|| {
                build_transcription_request(
                    &client,
                    endpoint.clone(),
                    profile,
                    prepared_audio,
                    api_key_value.as_deref(),
                    "json",
                    false,
                )
            })?;
            ensure_operation_not_cancelled(cancellation)?;
            let fallback_response =
                expect_success(fallback_response, "audio transcription json fallback")?;
            return parse_transcription_response(fallback_response);
        }
        bail!(
            "audio transcription failed with HTTP {status}: {}",
            error_body.chars().take(600).collect::<String>()
        );
    }
    parse_transcription_response(expect_success(response, "audio transcription")?)
}

fn build_transcription_request(
    client: &reqwest::blocking::Client,
    endpoint: reqwest::Url,
    profile: &ApiProviderProfile,
    prepared_audio: &PreparedAudio,
    api_key: Option<&str>,
    response_format: &'static str,
    include_timestamp_granularities: bool,
) -> reqwest::blocking::RequestBuilder {
    let file_part = reqwest::blocking::multipart::Part::bytes(prepared_audio.bytes.clone())
        .file_name(prepared_audio.file_name.clone())
        .mime_str(&prepared_audio.mime_type)
        .unwrap_or_else(|_| reqwest::blocking::multipart::Part::bytes(Vec::new()));
    let mut form = reqwest::blocking::multipart::Form::new()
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

fn parse_transcription_response(response: reqwest::blocking::Response) -> Result<SyncedLyrics> {
    let body = response
        .json::<TranscriptionResponse>()
        .context("failed to parse audio transcription response")?;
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
