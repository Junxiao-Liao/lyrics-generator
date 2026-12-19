use crate::api_keys::ResolvedApiKey;
use crate::audio_api::{
    LyricRefinementRequest, NoTimestampedLyrics, StreamEventHandler, TranscriptionContext,
};
use crate::http::{
    blocking_client, endpoint_url, ensure_operation_not_cancelled, execute_async_with_retries,
    execute_with_retries, expect_async_success, expect_success, normalize_base_url,
    run_streaming_future, streaming_client, validate_endpoint_security,
};
use crate::prompts::{refinement_prompt, transcription_prompt};
use crate::sse_stream::{consume_streaming_json_response, StreamCompletion, StreamDelta};
use anyhow::{bail, Context, Result};
use base64::Engine;
use lyrics_audio::audio_preparation::{PreparedAudio, DEFAULT_INLINE_LIMIT_BYTES};
use lyrics_core::api_provider::ApiProviderProfile;
use lyrics_core::synced_lyrics::{extract_lrc_payload, parse_lrc, SyncedLyrics};
use serde_json::{json, Value};
use std::sync::atomic::AtomicBool;
use std::thread::sleep;
use std::time::Duration;

pub fn transcribe_with_gemini<'stream>(
    profile: &ApiProviderProfile,
    api_key: Option<&ResolvedApiKey>,
    prepared_audio: &PreparedAudio,
    transcription_context: TranscriptionContext<'_>,
    cancellation: Option<&AtomicBool>,
    on_event: Option<&'stream mut StreamEventHandler<'stream>>,
) -> Result<SyncedLyrics> {
    let completion = send_gemini_request(
        profile,
        api_key,
        prepared_audio,
        &transcription_prompt(
            prepared_audio.duration_milliseconds,
            transcription_context.generation_hints,
            transcription_context.metadata,
            transcription_context.audio_activity,
            transcription_context.chunk_window,
        ),
        cancellation,
        on_event,
    )?;
    parse_lrc_response(&completion.content)
}

pub fn refine_with_gemini<'stream>(
    profile: &ApiProviderProfile,
    api_key: Option<&ResolvedApiKey>,
    request: LyricRefinementRequest<'_>,
    cancellation: Option<&AtomicBool>,
    on_event: Option<&'stream mut StreamEventHandler<'stream>>,
) -> Result<SyncedLyrics> {
    let prompt = refinement_prompt(
        request.current_lyrics,
        request.critique,
        request.refinement_history,
        request.prepared_audio.duration_milliseconds,
        request.generation_hints,
        request.metadata,
    );
    let completion = send_gemini_request(
        profile,
        api_key,
        request.prepared_audio,
        &prompt,
        cancellation,
        on_event,
    )?;
    parse_lrc_response(&completion.content)
}

fn send_gemini_request<'stream>(
    profile: &ApiProviderProfile,
    api_key: Option<&ResolvedApiKey>,
    prepared_audio: &PreparedAudio,
    prompt: &str,
    cancellation: Option<&AtomicBool>,
    on_event: Option<&'stream mut StreamEventHandler<'stream>>,
) -> Result<StreamCompletion> {
    ensure_operation_not_cancelled(cancellation)?;
    let upload_client = blocking_client(profile.request_timeout_seconds)?;
    let api_key = api_key.context("Gemini requests require an API key")?;
    let uploaded_file = if prepared_audio.bytes.len() > DEFAULT_INLINE_LIMIT_BYTES {
        Some(GeminiRemoteFile::upload(
            &upload_client,
            profile,
            api_key,
            prepared_audio,
            cancellation,
        )?)
    } else {
        None
    };
    let audio_part = if let Some(uploaded_file) = &uploaded_file {
        json!({
            "fileData": {
                "mimeType": prepared_audio.mime_type,
                "fileUri": uploaded_file.uri
            }
        })
    } else {
        json!({
            "inlineData": {
                "mimeType": prepared_audio.mime_type,
                "data": base64::engine::general_purpose::STANDARD.encode(&prepared_audio.bytes)
            }
        })
    };
    ensure_operation_not_cancelled(cancellation)?;
    let mut endpoint = endpoint_url(
        &profile.base_url,
        &format!("models/{}:streamGenerateContent", profile.selected_model_id),
    )?;
    endpoint.query_pairs_mut().append_pair("alt", "sse");
    let body = json!({
        "contents": [
            {
                "role": "user",
                "parts": [
                    { "text": prompt },
                    audio_part
                ]
            }
        ]
    });
    let client = streaming_client(profile.request_timeout_seconds)?;
    let api_key_secret = api_key.secret.clone();
    run_streaming_future(async move {
        let response = execute_async_with_retries(cancellation, || {
            client
                .post(endpoint.clone())
                .header("x-goog-api-key", &api_key_secret)
                .header(
                    reqwest::header::ACCEPT,
                    "text/event-stream, application/json",
                )
                .json(&body)
        })
        .await?;
        ensure_operation_not_cancelled(cancellation)?;
        let response = expect_async_success(response, "Gemini streamGenerateContent").await?;
        consume_streaming_json_response(
            response,
            cancellation,
            extract_gemini_stream_delta,
            extract_gemini_completion,
            on_event,
        )
        .await
    })?
}

fn extract_gemini_stream_delta(response: &Value) -> Result<StreamDelta> {
    Ok(extract_gemini_object_delta(response))
}

fn extract_gemini_completion(response: &Value) -> Result<StreamCompletion> {
    let mut completion = StreamCompletion::default();
    if let Some(events) = response.as_array() {
        for event in events {
            merge_gemini_object(event, &mut completion);
        }
    } else {
        merge_gemini_object(response, &mut completion);
    }
    if completion.content.trim().is_empty() && completion.reasoning.trim().is_empty() {
        bail!("Gemini response did not contain text");
    }
    Ok(completion)
}

fn merge_gemini_object(response: &Value, completion: &mut StreamCompletion) {
    let delta = extract_gemini_object_delta(response);
    if let Some(reasoning) = delta.reasoning {
        completion.reasoning.push_str(&reasoning);
    }
    if let Some(content) = delta.content {
        completion.content.push_str(&content);
    }
    if delta.finish_reason.is_some() {
        completion.finish_reason = delta.finish_reason;
    }
}

fn extract_gemini_object_delta(response: &Value) -> StreamDelta {
    let Some(candidate) = response
        .get("candidates")
        .and_then(Value::as_array)
        .and_then(|candidates| candidates.first())
    else {
        return StreamDelta::default();
    };
    let mut reasoning = String::new();
    let mut content = String::new();
    if let Some(parts) = candidate
        .get("content")
        .and_then(|content| content.get("parts"))
        .and_then(Value::as_array)
    {
        for part in parts {
            let Some(text) = part.get("text").and_then(Value::as_str) else {
                continue;
            };
            if part.get("thought").and_then(Value::as_bool) == Some(true) {
                reasoning.push_str(text);
            } else {
                content.push_str(text);
            }
        }
    }
    StreamDelta {
        reasoning: (!reasoning.is_empty()).then_some(reasoning),
        content: (!content.is_empty()).then_some(content),
        finish_reason: candidate
            .get("finishReason")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|reason| !reason.is_empty())
            .map(ToOwned::to_owned),
    }
}

struct GeminiRemoteFile {
    client: reqwest::blocking::Client,
    base_url: String,
    api_key: String,
    name: String,
    uri: String,
    deleted: bool,
}

impl GeminiRemoteFile {
    fn upload(
        client: &reqwest::blocking::Client,
        profile: &ApiProviderProfile,
        api_key: &ResolvedApiKey,
        prepared_audio: &PreparedAudio,
        cancellation: Option<&AtomicBool>,
    ) -> Result<Self> {
        ensure_operation_not_cancelled(cancellation)?;
        let start_endpoint = gemini_upload_endpoint(&profile.base_url)?;
        let metadata = json!({
            "file": {
                "display_name": prepared_audio.file_name
            }
        });
        let start_response = execute_with_retries(cancellation, || {
            client
                .post(start_endpoint.clone())
                .header("x-goog-api-key", &api_key.secret)
                .header("X-Goog-Upload-Protocol", "resumable")
                .header("X-Goog-Upload-Command", "start")
                .header(
                    "X-Goog-Upload-Header-Content-Length",
                    prepared_audio.bytes.len().to_string(),
                )
                .header(
                    "X-Goog-Upload-Header-Content-Type",
                    &prepared_audio.mime_type,
                )
                .json(&metadata)
        })?;
        let start_response = expect_success(start_response, "Gemini file upload initialization")?;
        let upload_url = start_response
            .headers()
            .get("x-goog-upload-url")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
            .context("Gemini file upload response omitted the resumable upload URL")?;
        let upload_url = url::Url::parse(&upload_url)
            .context("Gemini file upload response returned an invalid resumable upload URL")?;
        validate_endpoint_security(&upload_url, true)?;
        ensure_operation_not_cancelled(cancellation)?;
        let upload_response = client
            .post(upload_url)
            .header("Content-Length", prepared_audio.bytes.len().to_string())
            .header("X-Goog-Upload-Offset", "0")
            .header("X-Goog-Upload-Command", "upload, finalize")
            .header("Content-Type", &prepared_audio.mime_type)
            .body(prepared_audio.bytes.clone())
            .send()
            .context("Gemini file bytes upload failed")?;
        let file_body = expect_success(upload_response, "Gemini file bytes upload")?
            .json::<Value>()
            .context("failed to parse Gemini file upload response")?;
        let file = file_body.get("file").unwrap_or(&file_body);
        let name = file
            .get("name")
            .and_then(Value::as_str)
            .context("Gemini file upload response omitted the file name")?
            .to_string();
        let uri = file
            .get("uri")
            .and_then(Value::as_str)
            .context("Gemini file upload response omitted the file URI")?
            .to_string();
        let remote_file = Self {
            client: client.clone(),
            base_url: profile.base_url.clone(),
            api_key: api_key.secret.clone(),
            name,
            uri,
            deleted: false,
        };
        remote_file.wait_until_active(cancellation)?;
        Ok(remote_file)
    }

    fn wait_until_active(&self, cancellation: Option<&AtomicBool>) -> Result<()> {
        for _ in 0..40 {
            ensure_operation_not_cancelled(cancellation)?;
            let endpoint = endpoint_url(&self.base_url, &self.name)?;
            let response = self
                .client
                .get(endpoint)
                .header("x-goog-api-key", &self.api_key)
                .send()
                .context("Gemini file status check failed")?;
            let body = expect_success(response, "Gemini file status check")?
                .json::<Value>()
                .context("failed to parse Gemini file status response")?;
            match body.get("state").and_then(Value::as_str) {
                Some("ACTIVE") => return Ok(()),
                Some("FAILED") => bail!("Gemini file processing failed"),
                _ => sleep(Duration::from_millis(500)),
            }
        }
        bail!("Gemini file did not become active in time")
    }
}

impl Drop for GeminiRemoteFile {
    fn drop(&mut self) {
        if self.deleted {
            return;
        }
        if let Ok(endpoint) = endpoint_url(&self.base_url, &self.name) {
            let _ = self
                .client
                .delete(endpoint)
                .header("x-goog-api-key", &self.api_key)
                .send();
        }
        self.deleted = true;
    }
}

fn gemini_upload_endpoint(base_url: &str) -> Result<url::Url> {
    let mut url = normalize_base_url(base_url)?;
    let path = url.path().trim_end_matches('/').to_string();
    let path = if let Some(prefix) = path.strip_suffix("/v1beta") {
        format!("{prefix}/upload/v1beta/files")
    } else {
        format!("{path}/upload/v1beta/files")
    };
    url.set_path(&path);
    validate_endpoint_security(&url, true)?;
    Ok(url)
}

fn parse_lrc_response(response_text: &str) -> Result<SyncedLyrics> {
    let Some(payload) = extract_lrc_payload(response_text) else {
        return Err(NoTimestampedLyrics.into());
    };
    parse_lrc(&payload).context("model response LRC could not be parsed")
}
