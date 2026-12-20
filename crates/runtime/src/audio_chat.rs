use crate::api_keys::ResolvedApiKey;
use crate::audio_api::{
    LyricRefinementRequest, NoTimestampedLyrics, StreamEventHandler, TranscriptionContext,
};
use crate::http::{
    endpoint_url, ensure_operation_not_cancelled, execute_async_with_retries, expect_async_success,
    run_streaming_future, streaming_client,
};
use crate::prompts::{
    refinement_user_prompt, transcription_system_prompt, transcription_user_prompt,
};
use crate::sse_stream::{
    consume_streaming_json_response, StreamCompletion, StreamDelta, StreamTextPart,
};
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
    transcription_context: TranscriptionContext<'_>,
    cancellation: Option<&AtomicBool>,
    on_event: Option<&'stream mut StreamEventHandler<'stream>>,
) -> Result<SyncedLyrics> {
    let completion = send_audio_chat_request(
        profile,
        api_key,
        prepared_audio,
        &transcription_system_prompt(),
        &transcription_user_prompt(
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

pub fn refine_with_audio_chat<'stream>(
    profile: &ApiProviderProfile,
    api_key: Option<&ResolvedApiKey>,
    request: LyricRefinementRequest<'_>,
    cancellation: Option<&AtomicBool>,
    on_event: Option<&'stream mut StreamEventHandler<'stream>>,
) -> Result<SyncedLyrics> {
    let user_prompt = refinement_user_prompt(
        request.current_lyrics,
        request.critique,
        request.refinement_history,
        request.prepared_audio.duration_milliseconds,
        request.generation_hints,
        request.metadata,
    );
    let completion = send_audio_chat_request(
        profile,
        api_key,
        request.prepared_audio,
        &transcription_system_prompt(),
        &user_prompt,
        cancellation,
        on_event,
    )?;
    parse_lrc_response(&completion.content)
}

fn send_audio_chat_request<'stream>(
    profile: &ApiProviderProfile,
    api_key: Option<&ResolvedApiKey>,
    prepared_audio: &PreparedAudio,
    system_prompt: &str,
    user_prompt: &str,
    cancellation: Option<&AtomicBool>,
    on_event: Option<&'stream mut StreamEventHandler<'stream>>,
) -> Result<StreamCompletion> {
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
            extract_openai_complete_message,
            on_event,
        )
        .await
    })?
}

fn extract_openai_stream_delta(response: &Value) -> Result<StreamDelta> {
    let Some(choice) = response
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first())
    else {
        return Ok(StreamDelta::default());
    };
    let delta = choice.get("delta");
    let message = choice.get("message");
    let content = delta
        .and_then(|delta| delta.get("content"))
        .and_then(extract_content_text)
        .or_else(|| {
            message
                .and_then(|message| message.get("content"))
                .and_then(extract_content_text)
        });
    let mut parts = delta
        .map(extract_reasoning_parts)
        .filter(|parts| !parts.is_empty())
        .or_else(|| message.map(extract_reasoning_parts))
        .unwrap_or_default();
    if let Some(content) = content.filter(|content| !content.is_empty()) {
        parts.push(StreamTextPart::Answer(content));
    }
    let finish_reason = choice
        .get("finish_reason")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|reason| !reason.is_empty())
        .map(ToOwned::to_owned);
    Ok(StreamDelta {
        parts,
        finish_reason,
    })
}

fn extract_openai_complete_message(response: &Value) -> Result<StreamCompletion> {
    let choice = response
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first())
        .context("audio chat response did not contain a choice")?;
    let message = choice
        .get("message")
        .context("audio chat response did not contain a message")?;
    let content = message
        .get("content")
        .and_then(extract_content_text)
        .unwrap_or_default();
    let reasoning_parts = extract_reasoning_parts(message);
    let reasoning = reasoning_parts
        .iter()
        .map(|part| part.text())
        .collect::<String>();
    if content.trim().is_empty() && reasoning.trim().is_empty() {
        return Err(anyhow::anyhow!(
            "audio chat response message had an unsupported content shape"
        ));
    }
    let mut completion = StreamCompletion {
        finish_reason: choice
            .get("finish_reason")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|reason| !reason.is_empty())
            .map(ToOwned::to_owned),
        ..StreamCompletion::default()
    };
    for part in reasoning_parts {
        completion.push_part(part);
    }
    if !content.is_empty() {
        completion.push_part(StreamTextPart::Answer(content));
    }
    Ok(completion)
}

fn extract_reasoning_parts(container: &Value) -> Vec<StreamTextPart> {
    for key in ["reasoning", "reasoning_content"] {
        if let Some(text) = container
            .get(key)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
        {
            return vec![StreamTextPart::Reasoning {
                text: text.to_string(),
                summary: false,
            }];
        }
    }
    let Some(details) = container.get("reasoning_details").and_then(Value::as_array) else {
        return Vec::new();
    };
    details
        .iter()
        .filter_map(|detail| {
            let detail_type = detail.get("type").and_then(Value::as_str);
            match detail_type {
                Some("reasoning.text") => detail
                    .get("text")
                    .and_then(Value::as_str)
                    .map(|text| (text, false)),
                Some("reasoning.summary") => detail
                    .get("summary")
                    .and_then(Value::as_str)
                    .map(|text| (text, true)),
                Some(_) => None,
                None => detail
                    .get("text")
                    .and_then(Value::as_str)
                    .map(|text| (text, false))
                    .or_else(|| {
                        detail
                            .get("summary")
                            .and_then(Value::as_str)
                            .map(|text| (text, true))
                    }),
            }
        })
        .filter(|(text, _)| !text.is_empty())
        .map(|(text, summary)| StreamTextPart::Reasoning {
            text: text.to_string(),
            summary,
        })
        .collect()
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
    let Some(payload) = extract_lrc_payload(response_text) else {
        return Err(NoTimestampedLyrics.into());
    };
    parse_lrc(&payload).context("model response LRC could not be parsed")
}
