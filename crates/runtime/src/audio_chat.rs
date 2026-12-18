use crate::api_keys::ResolvedApiKey;
use crate::audio_api::{LyricRefinementRequest, StreamChunkHandler};
use crate::http::{
    endpoint_url, ensure_operation_not_cancelled, execute_async_with_retries, expect_async_success,
    run_streaming_future, streaming_client,
};
use crate::prompts::{
    refinement_user_prompt, transcription_system_prompt, transcription_user_prompt,
};
use crate::sse_stream::consume_streaming_json_response;
use anyhow::{Context, Result};
use base64::Engine;
use lyrics_audio::audio_preparation::PreparedAudio;
use lyrics_core::api_provider::{ApiProviderPreset, ApiProviderProfile};
use lyrics_core::synced_lyrics::{extract_lrc_payload, parse_lrc, SyncedLyrics};
use serde_json::{json, Value};
use std::sync::atomic::AtomicBool;

pub fn transcribe_with_audio_chat<'stream>(
    profile: &ApiProviderProfile,
    api_key: Option<&ResolvedApiKey>,
    prepared_audio: &PreparedAudio,
    cancellation: Option<&AtomicBool>,
    on_chunk: Option<&'stream mut StreamChunkHandler<'stream>>,
) -> Result<SyncedLyrics> {
    let response_text = send_audio_chat_request(
        profile,
        api_key,
        prepared_audio,
        &transcription_system_prompt(),
        &transcription_user_prompt(prepared_audio.duration_milliseconds),
        cancellation,
        on_chunk,
    )?;
    parse_lrc_response(&response_text)
}

pub fn refine_with_audio_chat<'stream>(
    profile: &ApiProviderProfile,
    api_key: Option<&ResolvedApiKey>,
    request: LyricRefinementRequest<'_>,
    cancellation: Option<&AtomicBool>,
    on_chunk: Option<&'stream mut StreamChunkHandler<'stream>>,
) -> Result<SyncedLyrics> {
    let user_prompt = refinement_user_prompt(
        request.current_lyrics,
        request.critique,
        request.refinement_history,
        request.prepared_audio.duration_milliseconds,
    );
    let response_text = send_audio_chat_request(
        profile,
        api_key,
        request.prepared_audio,
        &transcription_system_prompt(),
        &user_prompt,
        cancellation,
        on_chunk,
    )?;
    parse_lrc_response(&response_text)
}

fn send_audio_chat_request<'stream>(
    profile: &ApiProviderProfile,
    api_key: Option<&ResolvedApiKey>,
    prepared_audio: &PreparedAudio,
    system_prompt: &str,
    user_prompt: &str,
    cancellation: Option<&AtomicBool>,
    on_chunk: Option<&'stream mut StreamChunkHandler<'stream>>,
) -> Result<String> {
    ensure_operation_not_cancelled(cancellation)?;
    let format = prepared_audio
        .openai_input_audio_format
        .clone()
        .context("prepared audio is not an OpenAI-compatible mp3/wav input")?;
    let client = streaming_client(profile.request_timeout_seconds)?;
    let endpoint = endpoint_url(&profile.base_url, "chat/completions")?;
    let audio_base64 = base64::engine::general_purpose::STANDARD.encode(&prepared_audio.bytes);
    let body = json!({
        "model": profile.selected_model_id,
        "messages": [
            {
                "role": "system",
                "content": system_prompt
            },
            {
                "role": "user",
                "content": [
                    { "type": "text", "text": user_prompt },
                    {
                        "type": "input_audio",
                        "input_audio": {
                            "data": audio_base64,
                            "format": format
                        }
                    }
                ]
            }
        ],
        "temperature": 0.1,
        "stream": true
    });
    let preset = profile.preset;
    let api_key_secret = api_key.map(|key| key.secret.clone());
    run_streaming_future(async move {
        let response = execute_async_with_retries(cancellation, || {
            let mut request = client
                .post(endpoint.clone())
                .header(
                    reqwest::header::ACCEPT,
                    "text/event-stream, application/json",
                )
                .json(&body);
            if let Some(secret) = &api_key_secret {
                request = request.bearer_auth(secret);
            }
            if matches!(preset, ApiProviderPreset::OpenRouter) {
                request = request
                    .header(
                        "HTTP-Referer",
                        "https://github.com/Junxiao-Liao/lyrics-generator",
                    )
                    .header("X-Title", "Lyrics Generator");
            }
            request
        })
        .await?;
        ensure_operation_not_cancelled(cancellation)?;
        let response = expect_async_success(response, "audio chat completion").await?;
        consume_streaming_json_response(
            response,
            cancellation,
            extract_openai_stream_delta,
            extract_openai_message_text,
            on_chunk,
        )
        .await
    })?
}

fn extract_openai_stream_delta(response: &Value) -> Result<Option<String>> {
    let Some(choice) = response
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first())
    else {
        return Ok(None);
    };
    let delta_text = choice
        .get("delta")
        .and_then(|delta| delta.get("content"))
        .and_then(extract_content_text);
    let message_text = choice
        .get("message")
        .and_then(|message| message.get("content"))
        .and_then(extract_content_text);
    Ok(delta_text.or(message_text))
}

fn extract_openai_message_text(response: &Value) -> Result<String> {
    let content = response
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first())
        .and_then(|choice| choice.get("message"))
        .and_then(|message| message.get("content"))
        .context("audio chat response did not contain a message")?;
    extract_content_text(content)
        .filter(|text| !text.trim().is_empty())
        .context("audio chat response message had an unsupported content shape")
}

fn extract_content_text(content: &Value) -> Option<String> {
    match content {
        Value::String(text) => Some(text.clone()),
        Value::Array(parts) => Some(
            parts
                .iter()
                .filter_map(|part| part.get("text").and_then(Value::as_str))
                .collect::<String>(),
        ),
        _ => None,
    }
}

fn parse_lrc_response(response_text: &str) -> Result<SyncedLyrics> {
    let payload = extract_lrc_payload(response_text)
        .context("model response did not contain timestamped LRC lines")?;
    parse_lrc(&payload).context("model response LRC could not be parsed")
}
