use crate::api_keys::ResolvedApiKey;
use crate::http::{
    blocking_client, endpoint_url, ensure_operation_not_cancelled, execute_with_retries,
    expect_success, normalize_base_url,
};
use crate::prompts::{refinement_prompt, transcription_prompt};
use anyhow::{bail, Context, Result};
use base64::Engine;
use lyrics_audio::audio_preparation::{PreparedAudio, DEFAULT_INLINE_LIMIT_BYTES};
use lyrics_core::api_provider::ApiProviderProfile;
use lyrics_core::refinement::LyricRefinementTurn;
use lyrics_core::synced_lyrics::{extract_lrc_payload, parse_lrc, SyncedLyrics};
use serde_json::{json, Value};
use std::sync::atomic::AtomicBool;
use std::thread::sleep;
use std::time::Duration;

pub fn transcribe_with_gemini(
    profile: &ApiProviderProfile,
    api_key: Option<&ResolvedApiKey>,
    prepared_audio: &PreparedAudio,
    cancellation: Option<&AtomicBool>,
) -> Result<SyncedLyrics> {
    let response_text = send_gemini_request(
        profile,
        api_key,
        prepared_audio,
        &transcription_prompt(prepared_audio.duration_milliseconds),
        cancellation,
    )?;
    parse_lrc_response(&response_text)
}

pub fn refine_with_gemini(
    profile: &ApiProviderProfile,
    api_key: Option<&ResolvedApiKey>,
    prepared_audio: &PreparedAudio,
    current_lyrics: &SyncedLyrics,
    critique: &str,
    refinement_history: &[LyricRefinementTurn],
    cancellation: Option<&AtomicBool>,
) -> Result<SyncedLyrics> {
    let prompt = refinement_prompt(
        current_lyrics,
        critique,
        refinement_history,
        prepared_audio.duration_milliseconds,
    );
    let response_text =
        send_gemini_request(profile, api_key, prepared_audio, &prompt, cancellation)?;
    parse_lrc_response(&response_text)
}

fn send_gemini_request(
    profile: &ApiProviderProfile,
    api_key: Option<&ResolvedApiKey>,
    prepared_audio: &PreparedAudio,
    prompt: &str,
    cancellation: Option<&AtomicBool>,
) -> Result<String> {
    ensure_operation_not_cancelled(cancellation)?;
    let client = blocking_client(profile.request_timeout_seconds)?;
    let api_key = api_key.context("Gemini requests require an API key")?;
    let uploaded_file = if prepared_audio.bytes.len() > DEFAULT_INLINE_LIMIT_BYTES {
        Some(GeminiRemoteFile::upload(
            &client,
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
    let endpoint = endpoint_url(
        &profile.base_url,
        &format!("models/{}:generateContent", profile.selected_model_id),
    )?;
    let body = json!({
        "contents": [
            {
                "role": "user",
                "parts": [
                    { "text": prompt },
                    audio_part
                ]
            }
        ],
        "generationConfig": {
            "temperature": 0.1
        }
    });
    let response = execute_with_retries(|| {
        client
            .post(endpoint.clone())
            .header("x-goog-api-key", &api_key.secret)
            .json(&body)
    })?;
    ensure_operation_not_cancelled(cancellation)?;
    let response_body = expect_success(response, "Gemini generateContent")?
        .json::<Value>()
        .context("failed to parse Gemini generateContent response")?;
    extract_gemini_text(&response_body)
}

fn extract_gemini_text(response: &Value) -> Result<String> {
    let parts = response
        .get("candidates")
        .and_then(Value::as_array)
        .and_then(|candidates| candidates.first())
        .and_then(|candidate| candidate.get("content"))
        .and_then(|content| content.get("parts"))
        .and_then(Value::as_array)
        .context("Gemini response did not contain content parts")?;
    let text = parts
        .iter()
        .filter_map(|part| part.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n");
    if text.trim().is_empty() {
        bail!("Gemini response did not contain text")
    } else {
        Ok(text)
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
        let start_response = execute_with_retries(|| {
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
    Ok(url)
}

fn parse_lrc_response(response_text: &str) -> Result<SyncedLyrics> {
    let payload = extract_lrc_payload(response_text)
        .context("model response did not contain timestamped LRC lines")?;
    parse_lrc(&payload).context("model response LRC could not be parsed")
}
