use crate::http::ensure_operation_not_cancelled;
use anyhow::{bail, Context, Result};
use serde_json::Value;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

pub const MAX_STREAMED_RESPONSE_BYTES: usize = 512 * 1024;
const MAX_STREAM_LINE_BYTES: usize = 128 * 1024;
const CANCELLATION_POLL_INTERVAL: Duration = Duration::from_millis(100);

pub async fn consume_streaming_json_response<'callback>(
    response: reqwest::Response,
    cancellation: Option<&AtomicBool>,
    mut extract_delta: impl FnMut(&Value) -> Result<Option<String>>,
    mut extract_complete_text: impl FnMut(&Value) -> Result<String>,
    mut on_chunk: Option<&'callback mut (dyn FnMut(&str) + Send + 'callback)>,
) -> Result<String> {
    ensure_operation_not_cancelled(cancellation)?;
    let event_stream = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .map(|value| value.to_ascii_lowercase().starts_with("text/event-stream"))
        .unwrap_or(false);
    if event_stream {
        read_event_stream(response, cancellation, &mut extract_delta, &mut on_chunk).await
    } else {
        let body = read_response_body_cancellable(response, cancellation).await?;
        let value: Value =
            serde_json::from_slice(&body).context("failed to parse JSON response body")?;
        reject_streaming_payload_error(&value)?;
        let text = extract_complete_text(&value)?;
        if !text.is_empty() {
            emit_chunk(&mut on_chunk, &text);
        }
        Ok(text)
    }
}

async fn read_event_stream<'callback>(
    response: reqwest::Response,
    cancellation: Option<&AtomicBool>,
    extract_delta: &mut impl FnMut(&Value) -> Result<Option<String>>,
    on_chunk: &mut Option<&'callback mut (dyn FnMut(&str) + Send + 'callback)>,
) -> Result<String> {
    let mut response = response;
    let mut parser = SseEventParser::default();
    let mut accumulated = String::new();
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
                    append_stream_payload(&payload, &mut accumulated, extract_delta, on_chunk)?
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
                append_stream_payload(&payload, &mut accumulated, extract_delta, on_chunk)?;
            }
        }
    }
    ensure_operation_not_cancelled(cancellation)?;
    if accumulated.trim().is_empty() {
        bail!("streaming response finished without model text");
    }
    Ok(accumulated)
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
    accumulated: &mut String,
    extract_delta: &mut impl FnMut(&Value) -> Result<Option<String>>,
    on_chunk: &mut Option<&'callback mut (dyn FnMut(&str) + Send + 'callback)>,
) -> Result<()> {
    let value: Value =
        serde_json::from_str(payload).context("streaming response event was not valid JSON")?;
    reject_streaming_payload_error(&value)?;
    if let Some(delta) = extract_delta(&value)? {
        if delta.is_empty() {
            return Ok(());
        }
        if accumulated.len().saturating_add(delta.len()) > MAX_STREAMED_RESPONSE_BYTES {
            bail!("model output exceeded safety limit; possible repetition loop");
        }
        accumulated.push_str(&delta);
        emit_chunk(on_chunk, &delta);
    }
    Ok(())
}

fn emit_chunk<'callback>(
    on_chunk: &mut Option<&'callback mut (dyn FnMut(&str) + Send + 'callback)>,
    chunk: &str,
) {
    if let Some(callback) = on_chunk.as_mut() {
        (**callback)(chunk);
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
