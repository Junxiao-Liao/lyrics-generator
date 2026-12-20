use crate::audio_api::{StreamEvent, StreamEventHandler};
use crate::http::ensure_operation_not_cancelled;
use anyhow::{bail, Context, Result};
use lyrics_core::song_queue::GenerationTranscriptBlockKind;
use serde_json::Value;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

pub const MAX_STREAMED_RESPONSE_BYTES: usize = 1024 * 1024;
const MAX_STREAM_LINE_BYTES: usize = 128 * 1024;
const CANCELLATION_POLL_INTERVAL: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamTextPart {
    Reasoning { text: String, summary: bool },
    Answer(String),
}

impl StreamTextPart {
    pub fn text(&self) -> &str {
        match self {
            Self::Reasoning { text, .. } => text,
            Self::Answer(text) => text,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StreamDelta {
    pub parts: Vec<StreamTextPart>,
    pub finish_reason: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StreamCompletion {
    pub parts: Vec<StreamTextPart>,
    pub reasoning: String,
    pub content: String,
    pub finish_reason: Option<String>,
}

impl StreamCompletion {
    pub fn push_part(&mut self, part: StreamTextPart) {
        match &part {
            StreamTextPart::Reasoning { text, .. } => self.reasoning.push_str(text),
            StreamTextPart::Answer(text) => self.content.push_str(text),
        }
        self.parts.push(part);
    }
}

pub async fn consume_streaming_json_response<'callback>(
    response: reqwest::Response,
    cancellation: Option<&AtomicBool>,
    mut extract_delta: impl FnMut(&Value) -> Result<StreamDelta>,
    mut extract_complete: impl FnMut(&Value) -> Result<StreamCompletion>,
    mut on_event: Option<&'callback mut StreamEventHandler<'callback>>,
) -> Result<StreamCompletion> {
    ensure_operation_not_cancelled(cancellation)?;
    let event_stream = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .map(|value| {
            value
                .trim()
                .to_ascii_lowercase()
                .starts_with("text/event-stream")
        })
        .unwrap_or(false);
    if event_stream {
        read_event_stream(response, cancellation, &mut extract_delta, &mut on_event).await
    } else {
        let body = read_response_body_cancellable(response, cancellation).await?;
        let value: Value =
            serde_json::from_slice(&body).context("failed to parse JSON response body")?;
        reject_streaming_payload_error(&value)?;
        let completion = extract_complete(&value)?;
        emit_completion_events(&completion, &mut on_event);
        validate_stream_completion(&completion)?;
        Ok(completion)
    }
}

async fn read_event_stream<'callback>(
    response: reqwest::Response,
    cancellation: Option<&AtomicBool>,
    extract_delta: &mut impl FnMut(&Value) -> Result<StreamDelta>,
    on_event: &mut Option<&'callback mut StreamEventHandler<'callback>>,
) -> Result<StreamCompletion> {
    let mut response = response;
    let mut parser = SseEventParser::default();
    let mut completion = StreamCompletion::default();
    let mut pending_bytes = Vec::new();
    let mut done = false;
    let mut eof = false;
    while !done && !eof {
        let Some(chunk) = read_chunk_cancellable(&mut response, cancellation).await? else {
            eof = true;
            break;
        };
        pending_bytes.extend_from_slice(&chunk);
        if pending_bytes.len() > MAX_STREAM_LINE_BYTES && !pending_bytes.contains(&b'\n') {
            bail!("streaming response contained an unterminated oversized line");
        }
        while let Some(line) = take_complete_line(&mut pending_bytes) {
            let line =
                String::from_utf8(line).context("streaming response line was not valid UTF-8")?;
            match parser.push_line(&line) {
                SseEvent::None => {}
                SseEvent::Done => {
                    done = true;
                    break;
                }
                SseEvent::Payload(payload) => {
                    append_stream_payload(&payload, &mut completion, extract_delta, on_event)?
                }
            }
        }
        ensure_operation_not_cancelled(cancellation)?;
    }
    if !done && eof {
        if !pending_bytes.is_empty() {
            let line = String::from_utf8(pending_bytes)
                .context("streaming response line was not valid UTF-8")?;
            let _ = parser.push_line(&line);
        }
        if let Some(payload) = parser.finish() {
            if payload.trim() != "[DONE]" {
                append_stream_payload(&payload, &mut completion, extract_delta, on_event)?;
            }
        }
    }
    ensure_operation_not_cancelled(cancellation)?;
    validate_stream_completion(&completion)?;
    Ok(completion)
}

fn validate_stream_completion(completion: &StreamCompletion) -> Result<()> {
    if !completion.content.trim().is_empty() {
        return Ok(());
    }
    if !completion.reasoning.trim().is_empty() {
        let finish_reason = completion
            .finish_reason
            .as_deref()
            .map(|reason| format!(" (finish reason: {reason})"))
            .unwrap_or_default();
        bail!("model finished reasoning without emitting lyrics{finish_reason}");
    }
    Ok(())
}

fn emit_completion_events<'callback>(
    completion: &StreamCompletion,
    on_event: &mut Option<&'callback mut StreamEventHandler<'callback>>,
) {
    for part in &completion.parts {
        emit_text_part_events(part, on_event);
    }
    if let Some(finish_reason) = completion.finish_reason.as_deref() {
        emit_event(on_event, StreamEvent::FinishReason(finish_reason));
    }
}

fn emit_text_part_events<'callback>(
    part: &StreamTextPart,
    on_event: &mut Option<&'callback mut StreamEventHandler<'callback>>,
) {
    match part {
        StreamTextPart::Reasoning { text, summary } => {
            emit_event(
                on_event,
                StreamEvent::TranscriptChunk {
                    clip_index: None,
                    kind: GenerationTranscriptBlockKind::ProviderReasoning,
                    reasoning_summary: *summary,
                    text,
                },
            );
        }
        StreamTextPart::Answer(text) => {
            emit_event(
                on_event,
                StreamEvent::TranscriptChunk {
                    clip_index: None,
                    kind: GenerationTranscriptBlockKind::ProviderAnswer,
                    reasoning_summary: false,
                    text,
                },
            );
            emit_event(on_event, StreamEvent::PartialLyricsDelta(text));
        }
    }
}

pub async fn read_response_body_cancellable(
    response: reqwest::Response,
    cancellation: Option<&AtomicBool>,
) -> Result<Vec<u8>> {
    let mut response = response;
    let mut body = Vec::new();
    while let Some(chunk) = read_chunk_cancellable(&mut response, cancellation).await? {
        if body.len().saturating_add(chunk.len()) > MAX_STREAMED_RESPONSE_BYTES {
            bail!("model output exceeded safety limit; possible repetition loop");
        }
        body.extend_from_slice(&chunk);
    }
    ensure_operation_not_cancelled(cancellation)?;
    Ok(body)
}

async fn read_chunk_cancellable(
    response: &mut reqwest::Response,
    cancellation: Option<&AtomicBool>,
) -> Result<Option<bytes::Bytes>> {
    let chunk = response.chunk();
    tokio::pin!(chunk);
    loop {
        ensure_operation_not_cancelled(cancellation)?;
        let poll_delay = tokio::time::sleep(CANCELLATION_POLL_INTERVAL);
        tokio::pin!(poll_delay);
        tokio::select! {
            result = &mut chunk => {
                return result.context("failed while reading streaming response");
            }
            _ = &mut poll_delay => {
                ensure_operation_not_cancelled(cancellation)?;
            }
        }
    }
}

fn append_stream_payload<'callback>(
    payload: &str,
    completion: &mut StreamCompletion,
    extract_delta: &mut impl FnMut(&Value) -> Result<StreamDelta>,
    on_event: &mut Option<&'callback mut StreamEventHandler<'callback>>,
) -> Result<()> {
    let value: Value =
        serde_json::from_str(payload).context("streaming response event was not valid JSON")?;
    reject_streaming_payload_error(&value)?;
    let delta = extract_delta(&value)?;
    let added_bytes = delta
        .parts
        .iter()
        .map(|part| part.text().len())
        .fold(0usize, usize::saturating_add);
    if completion
        .reasoning
        .len()
        .saturating_add(completion.content.len())
        .saturating_add(added_bytes)
        > MAX_STREAMED_RESPONSE_BYTES
    {
        bail!("model output exceeded safety limit; possible repetition loop");
    }
    for part in &delta.parts {
        if part.text().is_empty() {
            continue;
        }
        completion.push_part(part.clone());
        emit_text_part_events(part, on_event);
    }
    if let Some(finish_reason) = delta
        .finish_reason
        .as_deref()
        .filter(|finish_reason| !finish_reason.trim().is_empty())
    {
        completion.finish_reason = Some(finish_reason.to_string());
        emit_event(on_event, StreamEvent::FinishReason(finish_reason));
    }
    Ok(())
}

fn emit_event<'callback>(
    on_event: &mut Option<&'callback mut StreamEventHandler<'callback>>,
    event: StreamEvent<'_>,
) {
    if let Some(callback) = on_event.as_mut() {
        (**callback)(event);
    }
}

pub fn reject_streaming_payload_error(value: &Value) -> Result<()> {
    if let Some(error) = value.get("error") {
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .or_else(|| error.as_str())
            .unwrap_or("provider returned an inline streaming error");
        bail!(message.to_string());
    }
    Ok(())
}

#[derive(Default)]
struct SseEventParser {
    data_lines: Vec<String>,
}

enum SseEvent {
    None,
    Payload(String),
    Done,
}

impl SseEventParser {
    fn push_line(&mut self, line: &str) -> SseEvent {
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            return self.dispatch();
        }
        if line.starts_with(':') {
            return SseEvent::None;
        }
        if let Some(data) = line.strip_prefix("data:") {
            self.data_lines
                .push(data.strip_prefix(' ').unwrap_or(data).to_string());
        }
        SseEvent::None
    }

    fn finish(&mut self) -> Option<String> {
        match self.dispatch() {
            SseEvent::Payload(payload) => Some(payload),
            SseEvent::Done => Some("[DONE]".to_string()),
            SseEvent::None => None,
        }
    }

    fn dispatch(&mut self) -> SseEvent {
        if self.data_lines.is_empty() {
            return SseEvent::None;
        }
        let payload = std::mem::take(&mut self.data_lines).join("\n");
        if payload.trim() == "[DONE]" {
            SseEvent::Done
        } else {
            SseEvent::Payload(payload)
        }
    }
}

fn take_complete_line(pending_bytes: &mut Vec<u8>) -> Option<Vec<u8>> {
    let newline_position = pending_bytes.iter().position(|byte| *byte == b'\n')?;
    Some(pending_bytes.drain(..=newline_position).collect())
}
