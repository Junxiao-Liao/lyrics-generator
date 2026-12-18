use crate::api_keys::ResolvedApiKey;
use crate::http::{
    blocking_client, endpoint_url, ensure_operation_not_cancelled, execute_with_retries,
    expect_success,
};
use crate::prompts::{
    refinement_user_prompt, transcription_system_prompt, transcription_user_prompt,
};
use anyhow::{bail, Context, Result};
use base64::Engine;
use lyrics_audio::audio_preparation::PreparedAudio;
use lyrics_core::api_provider::{ApiProviderPreset, ApiProviderProfile};
use lyrics_core::refinement::LyricRefinementTurn;
use lyrics_core::synced_lyrics::{extract_lrc_payload, parse_lrc, SyncedLyrics};
use serde_json::{json, Value};
use std::sync::atomic::AtomicBool;

pub fn transcribe_with_audio_chat(
    profile: &ApiProviderProfile,
    api_key: Option<&ResolvedApiKey>,
    prepared_audio: &PreparedAudio,
    cancellation: Option<&AtomicBool>,
) -> Result<SyncedLyrics> {
    let response_text = send_audio_chat_request(
        profile,
        api_key,
        prepared_audio,
        &transcription_system_prompt(),
        &transcription_user_prompt(prepared_audio.duration_milliseconds),
        cancellation,
    )?;
    parse_lrc_response(&response_text)
}

pub fn refine_with_audio_chat(
    profile: &ApiProviderProfile,
    api_key: Option<&ResolvedApiKey>,
    prepared_audio: &PreparedAudio,
    current_lyrics: &SyncedLyrics,
    critique: &str,
    refinement_history: &[LyricRefinementTurn],
    cancellation: Option<&AtomicBool>,
) -> Result<SyncedLyrics> {
    let user_prompt = refinement_user_prompt(
        current_lyrics,
        critique,
        refinement_history,
        prepared_audio.duration_milliseconds,
    );
    let response_text = send_audio_chat_request(
        profile,
        api_key,
        prepared_audio,
        &transcription_system_prompt(),
        &user_prompt,
        cancellation,
    )?;
    parse_lrc_response(&response_text)
}

fn send_audio_chat_request(
    profile: &ApiProviderProfile,
    api_key: Option<&ResolvedApiKey>,
    prepared_audio: &PreparedAudio,
    system_prompt: &str,
    user_prompt: &str,
    cancellation: Option<&AtomicBool>,
) -> Result<String> {
    ensure_operation_not_cancelled(cancellation)?;
    let format = prepared_audio
        .openai_input_audio_format
        .clone()
        .context("prepared audio is not an OpenAI-compatible mp3/wav input")?;
    let client = blocking_client(profile.request_timeout_seconds)?;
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
        "temperature": 0.1
    });
    let response = execute_with_retries(|| {
        let mut request = client.post(endpoint.clone()).json(&body);
        if let Some(api_key) = api_key {
            request = request.bearer_auth(&api_key.secret);
        }
        if matches!(profile.preset, ApiProviderPreset::OpenRouter) {
            request = request
                .header(
                    "HTTP-Referer",
                    "https://github.com/Junxiao-Liao/lyrics-generator",
                )
                .header("X-Title", "Lyrics Generator");
        }
        request
    })?;
    ensure_operation_not_cancelled(cancellation)?;
    let response_body = expect_success(response, "audio chat completion")?
        .json::<Value>()
        .context("failed to parse audio chat completion response")?;
    extract_openai_message_text(&response_body)
}

fn extract_openai_message_text(response: &Value) -> Result<String> {
    let content = response
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first())
        .and_then(|choice| choice.get("message"))
        .and_then(|message| message.get("content"))
        .context("audio chat response did not contain a message")?;
    match content {
        Value::String(text) => Ok(text.clone()),
        Value::Array(parts) => Ok(parts
            .iter()
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n")),
        _ => bail!("audio chat response message had an unsupported content shape"),
    }
}

fn parse_lrc_response(response_text: &str) -> Result<SyncedLyrics> {
    let payload = extract_lrc_payload(response_text)
        .context("model response did not contain timestamped LRC lines")?;
    parse_lrc(&payload).context("model response LRC could not be parsed")
}
