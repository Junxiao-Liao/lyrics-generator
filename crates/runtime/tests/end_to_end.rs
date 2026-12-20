use base64::Engine;
use lyrics_audio::audio_activity::analyze_audio_activity;
use lyrics_audio::audio_preparation::{
    encode_mono_samples_as_wav_bytes, prepare_audio_for_upload, prepared_test_tone,
    DEFAULT_INLINE_LIMIT_BYTES,
};
use lyrics_audio::lyric_embedding::export_song_lyrics;
use lyrics_core::api_provider::{ApiProviderPreset, ApiProviderProfile};
use lyrics_core::output_file_naming::{
    output_file_name_pattern_is_valid, render_output_file_name, DEFAULT_OUTPUT_FILE_NAME_PATTERN,
};
use lyrics_core::song_metadata::SongMetadata;
use lyrics_core::song_queue::{
    AudioEmbeddingTarget, ExportPreferences, GenerationTranscriptBlockKind, LanguageScriptHint,
    SongGenerationHints, SongQueueItem, SongQueueStatus, TimestampAlignmentMode,
};
use lyrics_core::synced_lyrics::{
    format_lrc, format_lrc_timestamp, format_plain_text, parse_lrc, shift_all_timestamps,
    shift_timestamps_from_index, snap_timestamps_to_onsets, validate_synced_lyrics,
    LyricValidationSeverity, SyncedLyricLine, SyncedLyrics,
};
use lyrics_runtime::api_keys::{ApiKeySource, ResolvedApiKey};
use lyrics_runtime::audio_api::{
    refine_audio_lyrics, transcribe_audio, transcribe_audio_with_context, LyricRefinementRequest,
    StreamEvent, StreamEventHandler, TranscriptionContext,
};
use lyrics_runtime::batch::{BatchEvent, BatchRunnerHandle};
use lyrics_runtime::model_catalog::discover_audio_models;
use lyrics_runtime::updater::{
    check_for_updates_with_loopback_urls_for_testing,
    download_and_verify_update_with_loopback_urls_for_testing, verify_download_integrity,
    UpdateDistribution,
};
use lyrics_storage::app_paths::{AppPaths, StorageMode};
use lyrics_storage::app_settings::{load_settings, save_settings, AppSettings};
use lyrics_storage::application_log::{append_application_log, redact_application_log_message};
use lyrics_storage::secret_store;
use serde_json::json;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc::Receiver;
use std::thread::JoinHandle;
use uuid::Uuid;

#[test]
fn portable_mode_requires_explicit_marker_file() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let executable = temporary.path().join(if cfg!(windows) {
        "lyrics-generator.exe"
    } else {
        "lyrics-generator"
    });
    std::fs::write(&executable, b"test executable").expect("write executable placeholder");
    std::fs::create_dir_all(temporary.path().join("data")).expect("create data directory");
    assert_eq!(
        lyrics_storage::app_paths::portable_data_root_for_executable(&executable),
        None
    );
    std::fs::write(temporary.path().join("portable"), b"").expect("write portable marker");
    assert_eq!(
        lyrics_storage::app_paths::portable_data_root_for_executable(&executable),
        Some(temporary.path().join("data"))
    );
}

#[test]
fn application_logs_rotate_and_stay_inside_configured_log_directory() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let root = temporary.path().join("storage");
    let paths = AppPaths {
        storage_mode: StorageMode::Portable,
        config_dir: root.clone(),
        state_dir: root.clone(),
        data_dir: root.clone(),
        cache_dir: root.join("cache"),
        logs_dir: root.join("logs"),
        temp_audio_dir: root.join("cache").join("prepared-audio"),
        updates_dir: root.join("cache").join("updates"),
    };
    append_application_log(&paths, "info", "first diagnostic entry");
    std::fs::write(paths.log_file(), vec![b'x'; 2 * 1024 * 1024]).expect("grow active log");
    append_application_log(
        &paths,
        "error",
        "second diagnostic entry\nwith a detail line",
    );
    let active_log = std::fs::read_to_string(paths.log_file()).expect("read active log");
    assert!(active_log.contains("[error] second diagnostic entry"));
    assert!(active_log.contains("[error] with a detail line"));
    assert!(active_log
        .lines()
        .all(|line| line.contains('T') && line.contains('Z')));
    let rotated_log = root.join("logs").join("lyrics-generator.1.log");
    assert!(rotated_log.is_file());
    assert_eq!(
        std::fs::read_dir(root.join("logs"))
            .expect("read log directory")
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.path().is_file())
            .count(),
        2
    );
    let redacted = redact_application_log_message(
        "provider rejected abcd1234 and x",
        &["abcd1234".to_string(), "x".to_string()],
    );
    assert!(!redacted.contains("abcd1234"));
    assert!(redacted.contains("<redacted>"));
}

#[test]
fn openai_chat_audio_sends_real_audio_bytes_and_returns_lrc() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let audio_path = write_test_audio(temporary.path());
    let prepared = prepare_audio_for_upload(
        &audio_path,
        lyrics_core::api_provider::AudioApiProtocol::OpenAiCompatibleChatAudio,
        temporary.path(),
    )
    .expect("prepare audio");
    let original_bytes = prepared.bytes.clone();
    let (base_url, requests, server) = start_mock_server(1, move |_| {
        json_response(json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": "[00:01.00]first line\n[00:02.50]second line"
                }
            }]
        }))
    });
    let mut profile = ApiProviderProfile::new(ApiProviderPreset::OpenRouter);
    profile.base_url = base_url;
    profile.selected_model_id = "audio-chat-test".to_string();
    let key = test_key();
    let lyrics = transcribe_audio(&profile, Some(&key), &prepared, None, None, None, None)
        .expect("chat transcription");
    assert_eq!(lyrics.lines.len(), 2);
    assert_eq!(lyrics.lines[0].text, "first line");
    let request = requests.recv().expect("recorded request");
    let body = request_body_json(&request);
    let input_audio = body
        .pointer("/messages/1/content/1/input_audio")
        .expect("input_audio part present");
    assert_eq!(
        input_audio.get("format").and_then(|value| value.as_str()),
        Some("wav")
    );
    let system_prompt = body
        .pointer("/messages/0/content")
        .and_then(|value| value.as_str())
        .expect("system transcription prompt");
    for required_instruction in [
        "every sung or spoken vocal line",
        "strictly chronological",
        "native scripts",
        "code-switched",
        "within about 0.2 to 0.5 seconds",
        "preserve chorus repetitions",
        "skip purely instrumental",
        "never invent lyrics",
    ] {
        assert!(system_prompt.contains(required_instruction));
    }
    let encoded = input_audio
        .get("data")
        .and_then(|value| value.as_str())
        .expect("base64 audio data");
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .expect("decode submitted audio");
    assert_eq!(decoded, original_bytes);
    let request_headers = String::from_utf8_lossy(&request).to_ascii_lowercase();
    assert!(request_headers.contains("authorization: bearer test-key"));
    assert!(request_headers.contains("x-title: lyrics generator"));
    assert!(
        request_headers.contains("http-referer: https://github.com/junxiao-liao/lyrics-generator")
    );
    let original_audio_bytes = std::fs::read(&audio_path).expect("read original audio");
    let embedded = export_song_lyrics(
        &audio_path,
        &SongMetadata::unknown_for_path(&audio_path),
        &lyrics,
        &ExportPreferences::default(),
    )
    .expect("embed transcription in place");
    let backup_path = embedded.backup_path.expect("backup path");
    assert_eq!(
        std::fs::read(backup_path).expect("read backup"),
        original_audio_bytes
    );
    let sidecar = std::fs::read_to_string(embedded.lrc_path.expect("sidecar path"))
        .expect("read transcription sidecar");
    assert_eq!(sidecar, format_lrc(&lyrics, None));
    let inspection = lyrics_audio::audio_inspection::inspect_audio(&audio_path)
        .expect("inspect transcription embedding");
    assert!(inspection
        .existing_embedded_lyrics
        .expect("readable embedded transcription")
        .contains("first line"));
    server.join().expect("server thread");
}

#[test]
fn gemini_uses_inline_audio_and_transports_key_in_header() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let audio_path = write_test_audio(temporary.path());
    let prepared = prepare_audio_for_upload(
        &audio_path,
        lyrics_core::api_provider::AudioApiProtocol::GoogleGeminiNative,
        temporary.path(),
    )
    .expect("prepare audio");
    let original_bytes = prepared.bytes.clone();
    let (base_url, requests, server) = start_mock_server(1, move |_| {
        json_response(json!({
            "candidates": [{
                "content": {
                    "parts": [{ "text": "[00:00.50]gemini lyric" }]
                }
            }]
        }))
    });
    let mut profile = ApiProviderProfile::new(ApiProviderPreset::CustomGemini);
    profile.base_url = base_url;
    profile.selected_model_id = "gemini-audio-test".to_string();
    let key = test_key();
    let lyrics = transcribe_audio(&profile, Some(&key), &prepared, None, None, None, None)
        .expect("Gemini transcription");
    assert_eq!(lyrics.lines[0].text, "gemini lyric");
    let request = requests.recv().expect("recorded request");
    let request_text = String::from_utf8_lossy(&request);
    assert!(request_text.contains("x-goog-api-key: test-key"));
    assert!(!request_text
        .lines()
        .next()
        .unwrap_or_default()
        .contains("key="));
    let body = request_body_json(&request);
    let inline_data = body
        .pointer("/contents/0/parts/1/inlineData")
        .expect("inlineData audio part");
    let encoded = inline_data
        .get("data")
        .and_then(|value| value.as_str())
        .expect("Gemini base64 audio");
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .expect("decode Gemini audio");
    assert_eq!(decoded, original_bytes);
    server.join().expect("server thread");
}

#[test]
fn transcription_api_sends_multipart_audio_without_forcing_language() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let audio_path = write_test_audio(temporary.path());
    let prepared = prepare_audio_for_upload(
        &audio_path,
        lyrics_core::api_provider::AudioApiProtocol::OpenAiCompatibleTranscription,
        temporary.path(),
    )
    .expect("prepare audio");
    let original_bytes = prepared.bytes.clone();
    let (base_url, requests, server) = start_mock_server(1, move |_| {
        json_response(json!({
            "text": "first second",
            "language": "english",
            "segments": [
                { "start": 0.0, "end": 1.25, "text": "first" },
                { "start": 1.25, "end": 2.5, "text": "second" }
            ]
        }))
    });
    let mut profile = ApiProviderProfile::new(ApiProviderPreset::CustomOpenAiTranscription);
    profile.base_url = base_url;
    profile.selected_model_id = "whisper-test".to_string();
    let key = test_key();
    let mut transcript_parts = Vec::new();
    let mut partial_chunks = Vec::new();
    let lyrics = {
        let mut event_callback = |event: StreamEvent<'_>| match event {
            StreamEvent::TranscriptChunk {
                kind,
                reasoning_summary,
                text,
                ..
            } => transcript_parts.push((kind, reasoning_summary, text.to_string())),
            StreamEvent::PartialLyricsDelta(chunk) => partial_chunks.push(chunk.to_string()),
            _ => {}
        };
        let event_callback: &mut StreamEventHandler<'_> = &mut event_callback;
        transcribe_audio(
            &profile,
            Some(&key),
            &prepared,
            None,
            None,
            None,
            Some(event_callback),
        )
        .expect("transcription API result")
    };
    assert_eq!(lyrics.lines.len(), 2);
    assert_eq!(lyrics.detected_language.as_deref(), Some("english"));
    assert_eq!(lyrics.lines[1].start_milliseconds, 1250);
    let formatted = format_lrc(&lyrics, None);
    assert_eq!(
        transcript_parts,
        vec![(
            GenerationTranscriptBlockKind::FormattedTranscriptionFallback,
            false,
            formatted.clone()
        )]
    );
    assert_eq!(partial_chunks, vec![formatted]);
    assert!(!transcript_parts.iter().any(|(kind, _, _)| matches!(
        kind,
        GenerationTranscriptBlockKind::ProviderReasoning
            | GenerationTranscriptBlockKind::ProviderAnswer
    )));
    let request = requests.recv().expect("recorded request");
    let request_text = String::from_utf8_lossy(&request);
    assert!(request_text.contains("multipart/form-data"));
    assert!(request_text.contains("name=\"file\""));
    assert!(request_text.contains("name=\"model\""));
    assert!(!request_text.contains("name=\"language\""));
    assert!(request
        .windows(original_bytes.len().min(128))
        .any(|window| window == &original_bytes[..original_bytes.len().min(128)]));
    server.join().expect("server thread");
}

#[test]
fn transcription_api_falls_back_to_json_when_verbose_format_is_rejected() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let audio_path = write_test_audio(temporary.path());
    let prepared = prepare_audio_for_upload(
        &audio_path,
        lyrics_core::api_provider::AudioApiProtocol::OpenAiCompatibleTranscription,
        temporary.path(),
    )
    .expect("prepare audio");
    let (base_url, requests, server) = start_mock_server(2, move |request| {
        let request_text = String::from_utf8_lossy(request);
        if request_text.contains("verbose_json") {
            return MockResponse {
                status: 400,
                body: r#"{"error":{"message":"response_format verbose_json is unsupported"}}"#
                    .to_string(),
                headers: Vec::new(),
            };
        }
        json_response(json!({
            "text": "fallback lyric",
            "segments": [
                { "start": 0.25, "end": 1.0, "text": "fallback lyric" }
            ]
        }))
    });
    let mut profile = ApiProviderProfile::new(ApiProviderPreset::CustomOpenAiTranscription);
    profile.base_url = base_url;
    profile.selected_model_id = "json-only-transcription-test".to_string();
    let key = test_key();
    let lyrics = transcribe_audio(&profile, Some(&key), &prepared, None, None, None, None)
        .expect("json fallback result");
    assert_eq!(lyrics.lines[0].text, "fallback lyric");
    assert_eq!(lyrics.lines[0].start_milliseconds, 250);
    let first_request =
        String::from_utf8_lossy(&requests.recv().expect("verbose request")).to_string();
    let second_request =
        String::from_utf8_lossy(&requests.recv().expect("json fallback request")).to_string();
    assert!(first_request.contains("verbose_json"));
    assert!(first_request.contains("timestamp_granularities[]"));
    assert!(second_request.contains("\"json\"") || second_request.contains("json\r\n"));
    assert!(!second_request.contains("timestamp_granularities[]"));
    server.join().expect("server thread");
}

#[test]
fn openai_chat_audio_streams_sse_chunks_with_keepalive_comments() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let audio_path = write_test_audio(temporary.path());
    let prepared = prepare_audio_for_upload(
        &audio_path,
        lyrics_core::api_provider::AudioApiProtocol::OpenAiCompatibleChatAudio,
        temporary.path(),
    )
    .expect("prepare audio");
    let (base_url, requests, server) = start_streaming_mock_server(1, move |_, stream| {
        write_sse_headers(stream);
        write_sse_comment(stream, "OPENROUTER PROCESSING");
        write_openai_sse_delta(stream, "[00:01.00]first ");
        std::thread::sleep(std::time::Duration::from_millis(30));
        write_sse_comment(stream, "OPENROUTER PROCESSING");
        write_openai_sse_delta(stream, "line\n[00:02.50]second line");
        write_sse_payload(stream, "[DONE]");
    });
    let mut profile = ApiProviderProfile::new(ApiProviderPreset::OpenRouter);
    profile.base_url = base_url;
    profile.selected_model_id = "audio-chat-test".to_string();
    let key = test_key();
    let mut streamed_chunks = Vec::new();
    let lyrics = {
        let mut chunk_callback = |event: StreamEvent<'_>| {
            if let StreamEvent::PartialLyricsDelta(chunk) = event {
                streamed_chunks.push(chunk.to_string());
            }
        };
        let chunk_callback: &mut StreamEventHandler<'_> = &mut chunk_callback;
        transcribe_audio(
            &profile,
            Some(&key),
            &prepared,
            None,
            None,
            None,
            Some(chunk_callback),
        )
        .expect("streaming chat transcription")
    };
    assert_eq!(lyrics.lines.len(), 2);
    assert_eq!(lyrics.lines[0].text, "first line");
    assert_eq!(
        streamed_chunks,
        vec![
            "[00:01.00]first ".to_string(),
            "line\n[00:02.50]second line".to_string()
        ]
    );
    let request = requests.recv().expect("recorded streaming request");
    let body = request_body_json(&request);
    assert_eq!(
        body.get("stream").and_then(|value| value.as_bool()),
        Some(true)
    );
    let headers = String::from_utf8_lossy(&request).to_ascii_lowercase();
    assert!(headers.contains("accept: text/event-stream, application/json"));
    server.join().expect("streaming server");
}

#[test]
fn openai_chat_audio_falls_back_when_server_returns_non_streaming_json() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let audio_path = write_test_audio(temporary.path());
    let prepared = prepare_audio_for_upload(
        &audio_path,
        lyrics_core::api_provider::AudioApiProtocol::OpenAiCompatibleChatAudio,
        temporary.path(),
    )
    .expect("prepare audio");
    let (base_url, requests, server) = start_mock_server(1, move |_| {
        json_response(json!({
            "choices": [{
                "message": {
                    "reasoning_details": [
                        { "type": "reasoning.summary", "summary": "summary with  preserved spaces " },
                        { "type": "reasoning.text", "text": "thinking draft\nbefore answer" }
                    ],
                    "content": [
                        { "type": "text", "text": "[00:01.00]json fallback line\n[00:02.00]second  spaced line" }
                    ]
                }
            }]
        }))
    });
    let mut profile = ApiProviderProfile::new(ApiProviderPreset::CustomOpenAiChatAudio);
    profile.base_url = base_url;
    profile.selected_model_id = "audio-chat-test".to_string();
    let key = test_key();
    let mut streamed_chunks = Vec::new();
    let mut transcript_parts = Vec::new();
    let lyrics = {
        let mut chunk_callback = |event: StreamEvent<'_>| match event {
            StreamEvent::PartialLyricsDelta(chunk) => {
                streamed_chunks.push(chunk.to_string());
            }
            StreamEvent::TranscriptChunk {
                kind,
                reasoning_summary,
                text,
                ..
            } => transcript_parts.push((kind, reasoning_summary, text.to_string())),
            _ => {}
        };
        let chunk_callback: &mut StreamEventHandler<'_> = &mut chunk_callback;
        transcribe_audio(
            &profile,
            Some(&key),
            &prepared,
            None,
            None,
            None,
            Some(chunk_callback),
        )
        .expect("non-streaming JSON fallback")
    };
    assert_eq!(lyrics.lines.len(), 2);
    assert_eq!(lyrics.lines[0].text, "json fallback line");
    assert_eq!(lyrics.lines[1].text, "second  spaced line");
    assert_eq!(
        streamed_chunks,
        vec!["[00:01.00]json fallback line\n[00:02.00]second  spaced line"]
    );
    assert_eq!(
        transcript_parts,
        vec![
            (
                GenerationTranscriptBlockKind::ProviderReasoning,
                true,
                "summary with  preserved spaces ".to_string()
            ),
            (
                GenerationTranscriptBlockKind::ProviderReasoning,
                false,
                "thinking draft\nbefore answer".to_string()
            ),
            (
                GenerationTranscriptBlockKind::ProviderAnswer,
                false,
                "[00:01.00]json fallback line\n[00:02.00]second  spaced line".to_string()
            )
        ]
    );
    let body = request_body_json(&requests.recv().expect("recorded request"));
    assert_eq!(
        body.get("stream").and_then(|value| value.as_bool()),
        Some(true)
    );
    server.join().expect("server thread");
}

#[test]
fn openai_chat_audio_surfaces_inline_sse_provider_error() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let audio_path = write_test_audio(temporary.path());
    let prepared = prepare_audio_for_upload(
        &audio_path,
        lyrics_core::api_provider::AudioApiProtocol::OpenAiCompatibleChatAudio,
        temporary.path(),
    )
    .expect("prepare audio");
    let (base_url, _requests, server) = start_streaming_mock_server(1, move |_, stream| {
        write_sse_headers(stream);
        write_sse_payload(
            stream,
            &json!({ "error": { "message": "upstream audio decode failed" } }).to_string(),
        );
        write_sse_payload(stream, "[DONE]");
    });
    let mut profile = ApiProviderProfile::new(ApiProviderPreset::CustomOpenAiChatAudio);
    profile.base_url = base_url;
    profile.selected_model_id = "audio-chat-test".to_string();
    let error = transcribe_audio(
        &profile,
        Some(&test_key()),
        &prepared,
        None,
        None,
        None,
        None,
    )
    .expect_err("inline provider error must fail transcription");
    assert!(format!("{error:#}").contains("upstream audio decode failed"));
    server.join().expect("streaming server");
}

#[test]
fn streaming_transcription_cancels_immediately_on_infinite_loop() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let audio_path = write_test_audio(temporary.path());
    let prepared = prepare_audio_for_upload(
        &audio_path,
        lyrics_core::api_provider::AudioApiProtocol::OpenAiCompatibleChatAudio,
        temporary.path(),
    )
    .expect("prepare audio");
    let (base_url, _requests, server) = start_streaming_mock_server(1, move |_, stream| {
        write_sse_headers(stream);
        while write_openai_sse_delta(stream, "[00:01.00]loop\n") {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    });
    let mut profile = ApiProviderProfile::new(ApiProviderPreset::CustomOpenAiChatAudio);
    profile.base_url = base_url;
    profile.selected_model_id = "audio-chat-test".to_string();
    let cancellation = std::sync::atomic::AtomicBool::new(false);
    let mut chunk_count = 0usize;
    let started = std::time::Instant::now();
    let result = {
        let mut chunk_callback = |event: StreamEvent<'_>| {
            if !matches!(event, StreamEvent::PartialLyricsDelta(_)) {
                return;
            }
            chunk_count += 1;
            if chunk_count >= 3 {
                cancellation.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        };
        let chunk_callback: &mut StreamEventHandler<'_> = &mut chunk_callback;
        transcribe_audio(
            &profile,
            Some(&test_key()),
            &prepared,
            None,
            None,
            Some(&cancellation),
            Some(chunk_callback),
        )
    };
    let elapsed = started.elapsed();
    let error = result.expect_err("infinite stream must be cancelled");
    assert!(format!("{error:#}").contains("operation cancelled"));
    assert!(elapsed < std::time::Duration::from_secs(1));
    assert!(chunk_count >= 3);
    server.join().expect("streaming server");
}

#[test]
fn streaming_transcription_cancels_while_waiting_for_response_headers() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let audio_path = write_test_audio(temporary.path());
    let prepared = prepare_audio_for_upload(
        &audio_path,
        lyrics_core::api_provider::AudioApiProtocol::OpenAiCompatibleChatAudio,
        temporary.path(),
    )
    .expect("prepare audio");
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind stalled-response listener");
    let address = listener.local_addr().expect("listener address");
    let (server_done_sender, server_done_receiver) = std::sync::mpsc::channel();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept stalled-response client");
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(3)))
            .expect("set stalled-response read timeout");
        let mut buffer = [0u8; 4096];
        loop {
            match stream.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
        }
        server_done_sender
            .send(())
            .expect("report stalled-response server completion");
    });
    let mut profile = ApiProviderProfile::new(ApiProviderPreset::CustomOpenAiChatAudio);
    profile.base_url = format!("http://{address}");
    profile.selected_model_id = "audio-chat-test".to_string();
    let cancellation = std::sync::atomic::AtomicBool::new(false);
    let started = std::time::Instant::now();
    let result = std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(100));
            cancellation.store(true, std::sync::atomic::Ordering::Relaxed);
        });
        transcribe_audio(
            &profile,
            Some(&test_key()),
            &prepared,
            None,
            None,
            Some(&cancellation),
            None,
        )
    });
    let elapsed = started.elapsed();
    let error = result.expect_err("stalled response must be cancelled");
    assert!(format!("{error:#}").contains("operation cancelled"));
    assert!(elapsed < std::time::Duration::from_secs(2));
    server_done_receiver
        .recv_timeout(std::time::Duration::from_secs(2))
        .expect("stalled-response server observes disconnected client");
    server.join().expect("stalled-response server");
}

#[test]
fn streaming_transcription_aborts_on_runaway_size_limit() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let audio_path = write_test_audio(temporary.path());
    let prepared = prepare_audio_for_upload(
        &audio_path,
        lyrics_core::api_provider::AudioApiProtocol::OpenAiCompatibleChatAudio,
        temporary.path(),
    )
    .expect("prepare audio");
    let oversized_delta = "x".repeat(8 * 1024);
    let (base_url, _requests, server) = start_streaming_mock_server(1, move |_, stream| {
        write_sse_headers(stream);
        while write_openai_sse_delta(stream, &oversized_delta) {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    });
    let mut profile = ApiProviderProfile::new(ApiProviderPreset::CustomOpenAiChatAudio);
    profile.base_url = base_url;
    profile.selected_model_id = "audio-chat-test".to_string();
    let mut streamed_byte_count = 0usize;
    let started = std::time::Instant::now();
    let result = {
        let mut chunk_callback = |event: StreamEvent<'_>| {
            if let StreamEvent::PartialLyricsDelta(chunk) = event {
                streamed_byte_count += chunk.len();
            }
        };
        let chunk_callback: &mut StreamEventHandler<'_> = &mut chunk_callback;
        transcribe_audio(
            &profile,
            Some(&test_key()),
            &prepared,
            None,
            None,
            None,
            Some(chunk_callback),
        )
    };
    let error = result.expect_err("runaway stream must hit the safety cap");
    assert!(format!("{error:#}").contains("exceeded safety limit"));
    assert!(started.elapsed() < std::time::Duration::from_secs(4));
    assert!(streamed_byte_count <= lyrics_runtime::sse_stream::MAX_STREAMED_RESPONSE_BYTES);
    server.join().expect("streaming server");
}

#[test]
fn streaming_idle_timeout_allows_slow_active_stream_and_fails_stalled_stream() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let audio_path = write_test_audio(temporary.path());
    let prepared = prepare_audio_for_upload(
        &audio_path,
        lyrics_core::api_provider::AudioApiProtocol::OpenAiCompatibleChatAudio,
        temporary.path(),
    )
    .expect("prepare audio");
    let (active_base_url, _active_requests, active_server) =
        start_streaming_mock_server(1, move |_, stream| {
            write_sse_headers(stream);
            for chunk in ["[00:01.00]slow but active stream\n", "[00:02.00]", "done"] {
                std::thread::sleep(std::time::Duration::from_secs(6));
                if !write_openai_sse_delta(stream, chunk) {
                    return;
                }
            }
            write_sse_payload(stream, "[DONE]");
        });
    let (stalled_base_url, _stalled_requests, stalled_server) =
        start_streaming_mock_server(1, move |_, stream| {
            write_sse_headers(stream);
            std::thread::sleep(std::time::Duration::from_secs(25));
        });
    let attempt_count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let handler_attempt_count = attempt_count.clone();
    let (retry_base_url, retry_requests, retry_server) =
        start_streaming_mock_server(2, move |_, stream| {
            let attempt = handler_attempt_count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if attempt == 0 {
                std::thread::sleep(std::time::Duration::from_secs(17));
                return;
            }
            write_sse_headers(stream);
            write_openai_sse_delta(stream, "[00:01.00]retry succeeded");
            write_sse_payload(stream, "[DONE]");
        });
    let mut active_profile = ApiProviderProfile::new(ApiProviderPreset::CustomOpenAiChatAudio);
    active_profile.base_url = active_base_url;
    active_profile.selected_model_id = "audio-chat-test".to_string();
    active_profile.request_timeout_seconds = 15;
    let mut stalled_profile = active_profile.clone();
    stalled_profile.base_url = stalled_base_url;
    let mut retry_profile = active_profile.clone();
    retry_profile.base_url = retry_base_url;
    let key = test_key();
    let prepared = &prepared;
    let key = &key;
    let (active_result, stalled_result, retry_result) = std::thread::scope(|scope| {
        let active = scope.spawn(|| {
            let started = std::time::Instant::now();
            let result =
                transcribe_audio(&active_profile, Some(key), prepared, None, None, None, None);
            (result, started.elapsed())
        });
        let stalled = scope.spawn(|| {
            let started = std::time::Instant::now();
            let result = transcribe_audio(
                &stalled_profile,
                Some(key),
                prepared,
                None,
                None,
                None,
                None,
            );
            (result, started.elapsed())
        });
        let retry = scope.spawn(|| {
            transcribe_audio(&retry_profile, Some(key), prepared, None, None, None, None)
        });
        (
            active.join().expect("active stream thread"),
            stalled.join().expect("stalled stream thread"),
            retry.join().expect("retry stream thread"),
        )
    });
    let (active_lyrics, active_elapsed) = active_result;
    let active_lyrics =
        active_lyrics.expect("slow but active stream must not hit the idle timeout");
    assert!(active_elapsed > std::time::Duration::from_secs(15));
    assert_eq!(active_lyrics.lines.len(), 2);
    active_server.join().expect("active streaming server");

    let (stalled_error, stalled_elapsed) = stalled_result;
    let stalled_error = stalled_error.expect_err("stalled stream must hit the idle timeout");
    assert!(format!("{stalled_error:#}")
        .to_ascii_lowercase()
        .contains("timed out"));
    assert!(stalled_elapsed < std::time::Duration::from_secs(18));
    stalled_server.join().expect("stalled streaming server");

    let retry_lyrics = retry_result.expect("pre-header timeout should be retried");
    assert_eq!(retry_lyrics.lines[0].text, "retry succeeded");
    assert!(retry_requests.recv().is_ok());
    assert!(retry_requests.recv().is_ok());
    retry_server.join().expect("retry streaming server");
}

#[test]
fn gemini_streams_sse_candidates_and_supports_cancellation() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let audio_path = write_test_audio(temporary.path());
    let prepared = prepare_audio_for_upload(
        &audio_path,
        lyrics_core::api_provider::AudioApiProtocol::GoogleGeminiNative,
        temporary.path(),
    )
    .expect("prepare audio");
    let attempt_count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let handler_attempt_count = attempt_count.clone();
    let (base_url, requests, server) = start_streaming_mock_server(2, move |_, stream| {
        let attempt = handler_attempt_count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        write_sse_headers(stream);
        if attempt == 0 {
            write_gemini_sse_delta(stream, "[00:00.50]gemini ");
            std::thread::sleep(std::time::Duration::from_millis(20));
            write_gemini_sse_delta(stream, "streaming lyric");
            write_sse_payload(stream, "[DONE]");
        } else {
            while write_gemini_sse_delta(stream, "[00:01.00]loop\n") {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
    });
    let mut profile = ApiProviderProfile::new(ApiProviderPreset::CustomGemini);
    profile.base_url = base_url;
    profile.selected_model_id = "gemini-audio-test".to_string();
    let key = test_key();
    let mut streamed_chunks = Vec::new();
    let lyrics = {
        let mut chunk_callback = |event: StreamEvent<'_>| {
            if let StreamEvent::PartialLyricsDelta(chunk) = event {
                streamed_chunks.push(chunk.to_string());
            }
        };
        let chunk_callback: &mut StreamEventHandler<'_> = &mut chunk_callback;
        transcribe_audio(
            &profile,
            Some(&key),
            &prepared,
            None,
            None,
            None,
            Some(chunk_callback),
        )
        .expect("Gemini streaming transcription")
    };
    assert_eq!(lyrics.lines[0].text, "gemini streaming lyric");
    assert_eq!(streamed_chunks.len(), 2);
    let first_request = requests.recv().expect("first Gemini request");
    let first_line = String::from_utf8_lossy(&first_request)
        .lines()
        .next()
        .unwrap_or_default()
        .to_string();
    assert!(first_line.contains("streamGenerateContent?alt=sse"));
    let cancellation = std::sync::atomic::AtomicBool::new(false);
    let mut chunk_count = 0usize;
    let result = {
        let mut chunk_callback = |event: StreamEvent<'_>| {
            if !matches!(event, StreamEvent::PartialLyricsDelta(_)) {
                return;
            }
            chunk_count += 1;
            if chunk_count >= 2 {
                cancellation.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        };
        let chunk_callback: &mut StreamEventHandler<'_> = &mut chunk_callback;
        transcribe_audio(
            &profile,
            Some(&key),
            &prepared,
            None,
            None,
            Some(&cancellation),
            Some(chunk_callback),
        )
    };
    assert!(
        format!("{:#}", result.expect_err("Gemini stream must cancel"))
            .contains("operation cancelled")
    );
    server.join().expect("Gemini streaming server");
}

#[test]
fn gemini_non_streaming_fallback_preserves_alternating_thought_and_answer_order() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let audio_path = write_test_audio(temporary.path());
    let prepared = prepare_audio_for_upload(
        &audio_path,
        lyrics_core::api_provider::AudioApiProtocol::GoogleGeminiNative,
        temporary.path(),
    )
    .expect("prepare audio");
    let (base_url, _requests, server) = start_mock_server(1, move |_| {
        json_response(json!({
            "candidates": [{
                "content": {
                    "parts": [
                        { "thought": true, "text": "first thought [00:00.00] " },
                        { "text": "[00:01.00]first " },
                        { "thought": true, "text": "second thought [00:00.30]" },
                        { "text": "line\n[00:02.00]second line" }
                    ]
                },
                "finishReason": "STOP"
            }]
        }))
    });
    let mut profile = ApiProviderProfile::new(ApiProviderPreset::CustomGemini);
    profile.base_url = base_url;
    profile.selected_model_id = "gemini-audio-test".to_string();
    let key = test_key();
    let mut transcript_parts = Vec::new();
    let mut finish_reasons = Vec::new();
    let lyrics = {
        let mut chunk_callback = |event: StreamEvent<'_>| match event {
            StreamEvent::TranscriptChunk {
                kind,
                reasoning_summary,
                text,
                ..
            } => transcript_parts.push((kind, reasoning_summary, text.to_string())),
            StreamEvent::FinishReason(reason) => finish_reasons.push(reason.to_string()),
            _ => {}
        };
        let chunk_callback: &mut StreamEventHandler<'_> = &mut chunk_callback;
        transcribe_audio(
            &profile,
            Some(&key),
            &prepared,
            None,
            None,
            None,
            Some(chunk_callback),
        )
        .expect("Gemini non-streaming fallback")
    };
    assert_eq!(
        transcript_parts,
        vec![
            (
                GenerationTranscriptBlockKind::ProviderReasoning,
                false,
                "first thought [00:00.00] ".to_string()
            ),
            (
                GenerationTranscriptBlockKind::ProviderAnswer,
                false,
                "[00:01.00]first ".to_string()
            ),
            (
                GenerationTranscriptBlockKind::ProviderReasoning,
                false,
                "second thought [00:00.30]".to_string()
            ),
            (
                GenerationTranscriptBlockKind::ProviderAnswer,
                false,
                "line\n[00:02.00]second line".to_string()
            )
        ]
    );
    assert_eq!(finish_reasons, vec!["STOP".to_string()]);
    assert_eq!(lyrics.lines.len(), 2);
    assert_eq!(lyrics.lines[0].text, "first line");
    server.join().expect("server thread");
}

#[test]
fn batch_runner_emits_live_stream_chunks_and_isolates_single_song_stop() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let mut endless_audio = prepared_test_tone().bytes.clone();
    if let Some(last) = endless_audio.last_mut() {
        *last = last.wrapping_add(1);
    }
    let normal_audio = prepared_test_tone().bytes.clone();
    let endless_marker = base64::engine::general_purpose::STANDARD.encode(&endless_audio);
    let normal_marker = base64::engine::general_purpose::STANDARD.encode(&normal_audio);
    let endless_path = temporary.path().join("endless.wav");
    let normal_path = temporary.path().join("normal.wav");
    std::fs::write(&endless_path, &endless_audio).expect("write endless audio");
    std::fs::write(&normal_path, &normal_audio).expect("write normal audio");
    let (base_url, _requests, server) = start_streaming_mock_server(2, move |request, stream| {
        let request_text = String::from_utf8_lossy(request);
        write_sse_headers(stream);
        if request_text.contains(&endless_marker) {
            while write_openai_sse_delta(stream, "[00:01.00]endless\n") {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        } else {
            assert!(request_text.contains(&normal_marker));
            write_openai_sse_delta(stream, "[00:01.00]normal lyric");
            write_sse_payload(stream, "[DONE]");
        }
    });
    let mut profile = ApiProviderProfile::new(ApiProviderPreset::CustomOpenAiChatAudio);
    profile.base_url = base_url;
    profile.selected_model_id = "audio-chat-test".to_string();
    let endless_item = SongQueueItem::new(
        endless_path,
        SongMetadata::unknown_for_path(std::path::Path::new("endless.wav")),
    );
    let normal_item = SongQueueItem::new(
        normal_path,
        SongMetadata::unknown_for_path(std::path::Path::new("normal.wav")),
    );
    let endless_id = endless_item.id;
    let normal_id = normal_item.id;
    let runner = BatchRunnerHandle::new();
    let (sender, receiver) = async_channel::unbounded();
    assert!(runner.start_generation(
        vec![endless_item, normal_item],
        profile,
        Some(test_key()),
        2,
        temporary.path().join("prepared"),
        sender,
    ));
    let wait_deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    let mut early_events = Vec::new();
    while std::time::Instant::now() < wait_deadline {
        while let Ok(event) = receiver.try_recv() {
            if matches!(
                event,
                lyrics_runtime::batch::BatchEvent::PartialLyricsDelta { song_id, .. }
                    if song_id == endless_id
            ) {
                runner.cancel_song(endless_id);
                early_events.push(event);
                break;
            }
            early_events.push(event);
        }
        if early_events.iter().any(|event| {
            matches!(
                event,
                lyrics_runtime::batch::BatchEvent::PartialLyricsDelta { song_id, .. }
                    if *song_id == endless_id
            )
        }) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    let mut events = early_events;
    while std::time::Instant::now() < deadline {
        while let Ok(event) = receiver.try_recv() {
            let finished = matches!(
                event,
                lyrics_runtime::batch::BatchEvent::BatchFinished { .. }
            );
            events.push(event);
            if finished {
                break;
            }
        }
        if events.iter().any(|event| {
            matches!(
                event,
                lyrics_runtime::batch::BatchEvent::BatchFinished { .. }
            )
        }) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(events.iter().any(|event| matches!(
        event,
        lyrics_runtime::batch::BatchEvent::PartialLyricsDelta { song_id, .. }
            if *song_id == endless_id
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        lyrics_runtime::batch::BatchEvent::JobStatus {
            song_id,
            status: SongQueueStatus::Cancelled,
            ..
        } if *song_id == endless_id
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        lyrics_runtime::batch::BatchEvent::JobStatus {
            song_id,
            status: SongQueueStatus::ReadyForReview,
            ..
        } if *song_id == normal_id
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        lyrics_runtime::batch::BatchEvent::BatchFinished {
            completed_count: 1,
            cancelled_count: 1,
            ..
        }
    )));
    server.join().expect("batch streaming server");
}

#[test]
fn encrypted_local_vault_roundtrip_hides_plaintext_and_rejects_tampering() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let root = temporary.path().join("storage");
    let paths = AppPaths {
        storage_mode: StorageMode::Portable,
        config_dir: root.clone(),
        state_dir: root.clone(),
        data_dir: root.clone(),
        cache_dir: root.join("cache"),
        logs_dir: root.join("logs"),
        temp_audio_dir: root.join("cache").join("prepared-audio"),
        updates_dir: root.join("cache").join("updates"),
    };
    paths.ensure_directories().expect("create test directories");
    let profile_id = Uuid::new_v4();
    let secret = "sk-test-secret-e2e9";
    let saved = secret_store::store_profile_api_key(&paths, profile_id, secret)
        .expect("store API key in encrypted vault");
    assert_eq!(
        saved.backend,
        secret_store::SecretStorageBackend::EncryptedLocalVault
    );
    assert_eq!(saved.masked_fingerprint, "••••e2e9");
    let vault_path = lyrics_storage::encrypted_vault::vault_file_path(&paths);
    let vault_bytes = std::fs::read(&vault_path).expect("read encrypted vault");
    let vault_text = String::from_utf8_lossy(&vault_bytes);
    assert!(!vault_text.contains(secret));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&vault_path)
                .expect("vault metadata")
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(lyrics_storage::encrypted_vault::vault_key_file_path(&paths))
                .expect("vault key metadata")
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
    let loaded = secret_store::load_profile_api_key(&paths, profile_id)
        .expect("load encrypted vault key")
        .expect("stored key present");
    assert_eq!(loaded.0, secret);
    assert_eq!(
        loaded.1,
        secret_store::SecretStorageBackend::EncryptedLocalVault
    );
    let replacement_secret = "sk-replacement-secret-e2e9";
    let replacement = secret_store::store_profile_api_key(&paths, profile_id, replacement_secret)
        .expect("replace API key in encrypted vault");
    assert_eq!(replacement.masked_fingerprint, "••••e2e9");
    let loaded = secret_store::load_profile_api_key(&paths, profile_id)
        .expect("load replaced vault key")
        .expect("replaced key present");
    assert_eq!(loaded.0, replacement_secret);
    secret_store::store_profile_api_key(&paths, profile_id, secret)
        .expect("restore original test key");
    let vault_bytes = std::fs::read(&vault_path).expect("reread encrypted vault");
    let original_vault_bytes = vault_bytes.clone();
    let mut vault_json: serde_json::Value =
        serde_json::from_slice(&vault_bytes).expect("parse vault JSON");
    let ciphertext = vault_json
        .pointer_mut(&format!("/entries/{profile_id}/ciphertext_base64"))
        .and_then(|value| value.as_str())
        .expect("ciphertext entry")
        .to_string();
    let replacement = if ciphertext.starts_with('A') {
        "B"
    } else {
        "A"
    };
    let tampered = format!("{replacement}{}", &ciphertext[1..]);
    *vault_json
        .pointer_mut(&format!("/entries/{profile_id}/ciphertext_base64"))
        .expect("mutable ciphertext entry") = serde_json::Value::String(tampered);
    std::fs::write(
        &vault_path,
        serde_json::to_vec(&vault_json).expect("serialize tampered vault"),
    )
    .expect("write tampered vault");
    assert!(secret_store::load_profile_api_key(&paths, profile_id).is_err());
    std::fs::write(&vault_path, original_vault_bytes).expect("restore original vault");
    let loaded = secret_store::load_profile_api_key(&paths, profile_id)
        .expect("reload original vault")
        .expect("restored key present");
    assert_eq!(loaded.0, secret);
    secret_store::delete_profile_api_key(&paths, profile_id).expect("delete vault key");
    assert!(secret_store::load_profile_api_key(&paths, profile_id)
        .expect("load after delete")
        .is_none());
}

#[test]
fn export_modes_support_embed_only_lrc_only_and_combined() {
    use sha2::{Digest, Sha256};
    let temporary = tempfile::tempdir().expect("temporary directory");
    let fixture_bytes = include_bytes!("fixtures/fixture.mp3").as_slice();
    let lyrics = parse_lrc("[00:00.10]export mode lyric").expect("lyrics");
    let hash =
        |path: &std::path::Path| Sha256::digest(std::fs::read(path).expect("read hashed file"));

    let embed_only_path = temporary.path().join("embed-only.mp3");
    std::fs::write(&embed_only_path, fixture_bytes).expect("write embed-only fixture");
    let embed_only = ExportPreferences {
        embed_into_audio: true,
        write_lrc_files: false,
        create_backup_before_in_place_edit: false,
        ..ExportPreferences::default()
    };
    let result = export_song_lyrics(
        &embed_only_path,
        &SongMetadata::unknown_for_path(&embed_only_path),
        &lyrics,
        &embed_only,
    )
    .expect("embed-only export");
    assert_eq!(result.embedded_audio_path.as_ref(), Some(&embed_only_path));
    assert!(result.lrc_path.is_none());
    assert!(
        lyrics_audio::audio_inspection::inspect_audio(&embed_only_path)
            .expect("inspect embed-only output")
            .existing_embedded_lyrics
            .expect("embedded lyrics")
            .contains("export mode lyric")
    );

    let lrc_only_path = temporary.path().join("lrc-only.mp3");
    std::fs::write(&lrc_only_path, fixture_bytes).expect("write lrc-only fixture");
    let original_hash = hash(&lrc_only_path);
    let lrc_only = ExportPreferences {
        embed_into_audio: false,
        write_lrc_files: true,
        output_directory: None,
        ..ExportPreferences::default()
    };
    let result = export_song_lyrics(
        &lrc_only_path,
        &SongMetadata::unknown_for_path(&lrc_only_path),
        &lyrics,
        &lrc_only,
    )
    .expect("lrc-only export");
    assert!(result.embedded_audio_path.is_none());
    let lrc_path = result.lrc_path.expect("lrc-only sidecar");
    assert_eq!(lrc_path, lrc_only_path.with_extension("lrc"));
    assert_eq!(
        std::fs::read_to_string(&lrc_path).expect("read lrc"),
        format_lrc(&lyrics, None)
    );
    assert_eq!(hash(&lrc_only_path), original_hash);

    let combined_source = temporary.path().join("combined.mp3");
    std::fs::write(&combined_source, fixture_bytes).expect("write combined fixture");
    let output_directory = temporary.path().join("combined-output");
    let combined = ExportPreferences {
        embed_into_audio: true,
        audio_embedding_target: AudioEmbeddingTarget::WriteCopyToDirectory,
        write_lrc_files: true,
        output_directory: Some(output_directory),
        create_backup_before_in_place_edit: false,
        ..ExportPreferences::default()
    };
    let result = export_song_lyrics(
        &combined_source,
        &SongMetadata::unknown_for_path(&combined_source),
        &lyrics,
        &combined,
    )
    .expect("combined export");
    let embedded_path = result.embedded_audio_path.expect("combined embedded audio");
    let lrc_path = result.lrc_path.expect("combined sidecar");
    assert_ne!(embedded_path, combined_source);
    assert_eq!(lrc_path, embedded_path.with_extension("lrc"));
    assert!(
        lyrics_audio::audio_inspection::inspect_audio(&embedded_path)
            .expect("inspect combined output")
            .existing_embedded_lyrics
            .expect("combined embedded lyrics")
            .contains("export mode lyric")
    );
    assert!(ExportPreferences {
        embed_into_audio: false,
        write_lrc_files: false,
        ..ExportPreferences::default()
    }
    .validate()
    .is_err());
}

#[test]
fn oversized_openai_chat_audio_downscales_to_8khz_or_errors_cleanly() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let audio_path = temporary.path().join("very-large-source.wav");
    let source_size = DEFAULT_INLINE_LIMIT_BYTES + 4096;
    std::fs::write(&audio_path, pcm_wave_bytes(source_size, 8_000, 2)).expect("write large wav");
    let prepared = prepare_audio_for_upload(
        &audio_path,
        lyrics_core::api_provider::AudioApiProtocol::OpenAiCompatibleChatAudio,
        temporary.path(),
    )
    .expect("oversized chat audio should use the 8 kHz fallback");
    assert!(!prepared.passed_through_original);
    assert!(prepared.bytes.len() <= DEFAULT_INLINE_LIMIT_BYTES);
    assert_eq!(wav_sample_rate(&prepared.bytes), 8_000);
}

#[test]
fn openrouter_model_discovery_is_strictly_audio_scoped() {
    let (base_url, requests, server) = start_mock_server(1, move |_| {
        json_response(json!({
            "data": [
                {
                    "id": "audio-model",
                    "name": "Audio Model",
                    "context_length": 128000,
                    "architecture": { "input_modalities": ["text", "audio"] },
                    "pricing": { "prompt": "0.1", "completion": "0.2" }
                },
                {
                    "id": "modality-audio-model",
                    "name": "Modality Audio",
                    "architecture": { "modality": "text+audio->text" }
                },
                {
                    "id": "text-only-model",
                    "name": "Text Only",
                    "architecture": { "input_modalities": ["text"] }
                }
            ]
        }))
    });
    let mut profile = ApiProviderProfile::new(ApiProviderPreset::OpenRouter);
    profile.base_url = base_url;
    let key = test_key();
    let models = discover_audio_models(&profile, Some(&key)).expect("discover models");
    assert_eq!(models.len(), 2);
    assert_eq!(models[0].model_id, "audio-model");
    assert_eq!(models[1].model_id, "modality-audio-model");
    assert!(models.iter().all(|model| model.verified_audio_input));
    assert!(models
        .iter()
        .all(|model| model.supports_follow_up_refinement));
    let request = requests.recv().expect("recorded request");
    assert!(String::from_utf8_lossy(&request)
        .to_ascii_lowercase()
        .contains("authorization: bearer test-key"));
    server.join().expect("server thread");
}

#[test]
fn openai_transcription_discovery_only_lists_whisper_timestamp_models() {
    let (base_url, _requests, server) = start_mock_server(1, move |_| {
        json_response(json!({
            "data": [
                { "id": "whisper-1", "name": "Whisper 1" },
                { "id": "gpt-4o-transcribe", "name": "GPT-4o Transcribe" },
                { "id": "gpt-transcribe", "name": "GPT Transcribe" }
            ]
        }))
    });
    let mut profile = ApiProviderProfile::new(ApiProviderPreset::OpenAiTranscription);
    profile.base_url = base_url;
    let key = test_key();
    let models =
        discover_audio_models(&profile, Some(&key)).expect("discover transcription models");
    assert_eq!(
        models
            .iter()
            .map(|model| model.model_id.as_str())
            .collect::<Vec<_>>(),
        vec!["whisper-1"]
    );
    assert!(models
        .iter()
        .all(|model| !model.supports_follow_up_refinement));
    server.join().expect("server thread");
}

#[test]
fn custom_endpoint_discovery_separates_chat_and_transcription_heuristics() {
    let (base_url, _requests, server) = start_mock_server(2, move |_| {
        json_response(json!({
            "data": [
                { "id": "whisper-local", "name": "Whisper Local" },
                { "id": "gpt-transcribe-local", "name": "Transcribe Local" },
                { "id": "omni-audio-chat", "name": "Omni Audio Chat" },
                { "id": "text-only-custom", "name": "Text Only" }
            ]
        }))
    });
    let key = test_key();
    let mut transcription_profile =
        ApiProviderProfile::new(ApiProviderPreset::CustomOpenAiTranscription);
    transcription_profile.base_url = base_url.clone();
    let transcription_models =
        discover_audio_models(&transcription_profile, Some(&key)).expect("transcription models");
    let transcription_ids = transcription_models
        .iter()
        .map(|model| model.model_id.as_str())
        .collect::<Vec<_>>();
    assert_eq!(transcription_ids, ["gpt-transcribe-local", "whisper-local"]);
    assert!(transcription_models
        .iter()
        .all(|model| !model.verified_audio_input));

    let mut chat_profile = ApiProviderProfile::new(ApiProviderPreset::CustomOpenAiChatAudio);
    chat_profile.base_url = base_url;
    let chat_models = discover_audio_models(&chat_profile, Some(&key)).expect("chat models");
    assert_eq!(
        chat_models
            .iter()
            .map(|model| model.model_id.as_str())
            .collect::<Vec<_>>(),
        ["omni-audio-chat"]
    );
    assert!(chat_models.iter().all(|model| !model.verified_audio_input));
    server.join().expect("server thread");
}

#[test]
fn gemini_model_discovery_excludes_non_audio_and_specialized_models() {
    let (base_url, requests, server) = start_mock_server(1, move |_| {
        json_response(json!({
            "models": [
                {
                    "name": "models/gemini-2.5-flash",
                    "displayName": "Gemini 2.5 Flash",
                    "inputTokenLimit": 1048576,
                    "supportedGenerationMethods": ["generateContent"]
                },
                {
                    "name": "models/gemini-3.5-flash",
                    "displayName": "Gemini 3.5 Flash",
                    "inputTokenLimit": 1048576,
                    "supportedGenerationMethods": ["generateContent"]
                },
                {
                    "name": "models/gemini-1.0-pro",
                    "displayName": "Gemini 1.0 Pro",
                    "supportedGenerationMethods": ["generateContent"]
                },
                {
                    "name": "models/gemini-2.5-flash-tts",
                    "displayName": "Gemini TTS",
                    "supportedGenerationMethods": ["generateContent"]
                },
                {
                    "name": "models/text-embedding-004",
                    "displayName": "Text Embedding",
                    "supportedGenerationMethods": ["embedContent"]
                },
                {
                    "name": "models/imagen-3.0",
                    "displayName": "Imagen",
                    "supportedGenerationMethods": ["generateContent"]
                }
            ]
        }))
    });
    let mut profile = ApiProviderProfile::new(ApiProviderPreset::GoogleGemini);
    profile.base_url = base_url;
    let key = test_key();
    let models = discover_audio_models(&profile, Some(&key)).expect("discover Gemini models");
    assert_eq!(
        models
            .iter()
            .map(|model| model.model_id.as_str())
            .collect::<Vec<_>>(),
        vec!["gemini-2.5-flash", "gemini-3.5-flash"]
    );
    assert!(models.iter().all(|model| model.verified_audio_input));
    let request = requests.recv().expect("recorded request");
    let request_text = String::from_utf8_lossy(&request).to_ascii_lowercase();
    assert!(request_text.starts_with("get /models"));
    assert!(request_text.contains("x-goog-api-key: test-key"));
    server.join().expect("server thread");
}

#[test]
fn refinement_request_contains_current_lrc_history_and_new_critique() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let audio_path = write_test_audio(temporary.path());
    let prepared = prepare_audio_for_upload(
        &audio_path,
        lyrics_core::api_provider::AudioApiProtocol::OpenAiCompatibleChatAudio,
        temporary.path(),
    )
    .expect("prepare audio");
    let current = parse_lrc("[00:01.00]old lyric").expect("parse current lrc");
    let (base_url, requests, server) = start_streaming_mock_server(1, move |_, stream| {
        write_sse_headers(stream);
        write_openai_sse_delta(stream, "[00:00.80]corrected ");
        let payload = json!({
            "choices": [{
                "delta": { "content": "lyric" }
            }]
        })
        .to_string();
        let split = payload.find("\"lyric\"").expect("JSON string split point");
        write_sse_multiline_payload(stream, &payload[..split], &payload[split..]);
        write_sse_payload(stream, "[DONE]");
    });
    let mut profile = ApiProviderProfile::new(ApiProviderPreset::CustomOpenAiChatAudio);
    profile.base_url = base_url;
    profile.selected_model_id = "audio-chat-test".to_string();
    let key = test_key();
    let history = vec![lyrics_core::refinement::LyricRefinementTurn {
        role: lyrics_core::refinement::RefinementRole::User,
        message: "previous correction".to_string(),
    }];
    let mut streamed_chunks = Vec::new();
    let refined = {
        let mut chunk_callback = |event: StreamEvent<'_>| {
            if let StreamEvent::PartialLyricsDelta(chunk) = event {
                streamed_chunks.push(chunk.to_string());
            }
        };
        let chunk_callback: &mut StreamEventHandler<'_> = &mut chunk_callback;
        refine_audio_lyrics(
            &profile,
            Some(&key),
            LyricRefinementRequest {
                prepared_audio: &prepared,
                current_lyrics: &current,
                critique: "move the line slightly earlier",
                refinement_history: &history,
                generation_hints: None,
                metadata: None,
            },
            None,
            Some(chunk_callback),
        )
        .expect("streaming refinement")
    };
    assert_eq!(refined.lines[0].text, "corrected lyric");
    assert_eq!(
        streamed_chunks,
        vec!["[00:00.80]corrected ".to_string(), "lyric".to_string()]
    );
    let request = requests.recv().expect("recorded request");
    let body = request_body_json(&request);
    let prompt = body
        .pointer("/messages/1/content/0/text")
        .and_then(|value| value.as_str())
        .expect("text prompt");
    assert!(prompt.contains("[00:01.00]old lyric"));
    assert!(prompt.contains("previous correction"));
    assert!(prompt.contains("move the line slightly earlier"));
    server.join().expect("server thread");

    let mut item = SongQueueItem::new(
        audio_path.clone(),
        SongMetadata::unknown_for_path(&audio_path),
    );
    item.generated_lyrics = Some(current.clone());
    item.refinement_history = history;
    item.apply_refined_lyrics(refined.clone(), "applied correction".to_string());
    assert_eq!(item.undo_history, vec![current]);
    assert_eq!(item.generated_lyrics, Some(refined));
    assert_eq!(item.status, SongQueueStatus::ReadyForReview);
    assert_eq!(item.refinement_history.len(), 2);
    assert!(matches!(
        item.refinement_history.last().map(|turn| &turn.role),
        Some(lyrics_core::refinement::RefinementRole::Assistant)
    ));
}

#[test]
fn oversized_supported_audio_is_transcoded_to_16khz_mono_wav() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let audio_path = temporary.path().join("large-source.wav");
    let source_bytes = pcm_wave_bytes(DEFAULT_INLINE_LIMIT_BYTES + 4096, 44_100, 2);
    std::fs::write(&audio_path, &source_bytes).expect("write large wav");
    let prepared = prepare_audio_for_upload(
        &audio_path,
        lyrics_core::api_provider::AudioApiProtocol::OpenAiCompatibleChatAudio,
        temporary.path(),
    )
    .expect("prepare oversized audio");
    assert!(!prepared.passed_through_original);
    assert_eq!(prepared.mime_type, "audio/wav");
    assert!(prepared.bytes.len() < source_bytes.len() / 2);
    assert!(prepared.bytes.starts_with(b"RIFF"));
    let source_frame_count = wav_data_bytes(&source_bytes).len() / 4;
    let expected_output_frames = (source_frame_count as f64 * 16_000.0 / 44_100.0).ceil() as usize;
    let output_samples = wav_data_bytes(&prepared.bytes)
        .as_chunks::<2>()
        .0
        .iter()
        .map(|sample| i16::from_le_bytes(*sample))
        .collect::<Vec<_>>();
    assert!((output_samples.len() as isize - expected_output_frames as isize).abs() <= 1);
    assert!(output_samples.iter().any(|sample| sample.abs() > 1_000));
    let comparison_range = 1_000..3_000;
    let mut dot_product = 0.0f64;
    let mut output_energy = 0.0f64;
    let mut expected_energy = 0.0f64;
    for index in comparison_range {
        let expected = (index as f32 / 16_000.0 * 440.0 * std::f32::consts::TAU).sin()
            * i16::MAX as f32
            * 0.25;
        let actual = output_samples[index] as f32;
        dot_product += f64::from(actual * expected);
        output_energy += f64::from(actual * actual);
        expected_energy += f64::from(expected * expected);
    }
    let correlation = dot_product / (output_energy.sqrt() * expected_energy.sqrt());
    assert!(
        correlation > 0.99,
        "resampled sine correlation was {correlation}"
    );
}

#[test]
fn gemini_large_supported_audio_passes_through_for_file_upload() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let audio_path = temporary.path().join("large-source.mp3");
    let source_bytes = vec![1_u8; DEFAULT_INLINE_LIMIT_BYTES + 1];
    std::fs::write(&audio_path, &source_bytes).expect("write large source");
    let prepared = prepare_audio_for_upload(
        &audio_path,
        lyrics_core::api_provider::AudioApiProtocol::GoogleGeminiNative,
        temporary.path(),
    )
    .expect("prepare large Gemini audio");
    assert!(prepared.passed_through_original);
    assert_eq!(prepared.bytes.len(), source_bytes.len());
    assert_eq!(prepared.mime_type, "audio/mpeg");
}

#[test]
fn gemini_large_file_upload_is_finalized_used_and_deleted() {
    let mut prepared = prepared_test_tone();
    prepared.bytes = vec![0_u8; DEFAULT_INLINE_LIMIT_BYTES + 1];
    let uploaded_size = prepared.bytes.len();
    let (base_url, requests, server) = start_mock_server(5, move |request| {
        let request_text = String::from_utf8_lossy(request);
        let first_line = request_text.lines().next().unwrap_or_default();
        let host = request_text
            .lines()
            .find_map(|line| line.strip_prefix("host: "))
            .unwrap_or_default()
            .to_string();
        if first_line.starts_with("POST /upload/v1beta/files") {
            return MockResponse {
                status: 200,
                body: "{}".to_string(),
                headers: vec![(
                    "x-goog-upload-url".to_string(),
                    format!("http://{host}/resumable-upload"),
                )],
            };
        }
        if first_line.starts_with("POST /resumable-upload") {
            return json_response(json!({
                "file": {
                    "name": "files/uploaded-audio",
                    "uri": "https://files.example/uploaded-audio",
                    "mimeType": "audio/wav"
                }
            }));
        }
        if first_line.starts_with("GET /files/uploaded-audio") {
            return json_response(json!({ "state": "ACTIVE" }));
        }
        if first_line.starts_with("POST /models/gemini-audio-test:streamGenerateContent") {
            return json_response(json!({
                "candidates": [{
                    "content": { "parts": [{ "text": "[00:00.50]large file lyric" }] }
                }]
            }));
        }
        json_response(json!({}))
    });
    let mut profile = ApiProviderProfile::new(ApiProviderPreset::CustomGemini);
    profile.base_url = base_url;
    profile.selected_model_id = "gemini-audio-test".to_string();
    let key = test_key();
    let lyrics = transcribe_audio(&profile, Some(&key), &prepared, None, None, None, None)
        .expect("large Gemini transcription");
    assert_eq!(lyrics.lines[0].text, "large file lyric");

    let upload_start = requests.recv().expect("upload initialization request");
    assert!(String::from_utf8_lossy(&upload_start).contains("x-goog-upload-command: start"));
    let upload_request = requests.recv().expect("upload byte request");
    let body_offset = upload_request
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("upload header terminator")
        + 4;
    assert_eq!(upload_request.len() - body_offset, uploaded_size);
    assert!(String::from_utf8_lossy(&upload_request)
        .contains("x-goog-upload-command: upload, finalize"));
    let status_request = requests.recv().expect("file status request");
    assert!(String::from_utf8_lossy(&status_request).starts_with("GET /files/uploaded-audio"));
    let generate_request = requests.recv().expect("generate request");
    let body = request_body_json(&generate_request);
    assert_eq!(
        body.pointer("/contents/0/parts/1/fileData/fileUri")
            .and_then(|value| value.as_str()),
        Some("https://files.example/uploaded-audio")
    );
    let delete_request = requests.recv().expect("remote file cleanup request");
    assert!(String::from_utf8_lossy(&delete_request).starts_with("DELETE /files/uploaded-audio"));
    server.join().expect("server thread");
}

#[test]
fn batch_retries_transient_failures_preserves_concurrency_and_isolates_permanent_failures() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let active_requests = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let maximum_active_requests = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let request_count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let responder_state = (
        active_requests.clone(),
        maximum_active_requests.clone(),
        request_count.clone(),
    );
    let (base_url, _requests, server) = start_mock_server(4, move |_| {
        let (active_requests, maximum_active_requests, request_count) = &responder_state;
        let active = active_requests.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        maximum_active_requests.fetch_max(active, std::sync::atomic::Ordering::SeqCst);
        std::thread::sleep(std::time::Duration::from_millis(150));
        active_requests.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        let request_number = request_count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if request_number == 0 {
            return MockResponse {
                status: 429,
                body: json!({ "error": "rate limited" }).to_string(),
                headers: vec![("retry-after".to_string(), "0".to_string())],
            };
        }
        if request_number == 1 {
            return MockResponse {
                status: 401,
                body: json!({ "error": "unauthorized" }).to_string(),
                headers: Vec::new(),
            };
        }
        json_response(json!({
            "choices": [{
                "message": { "content": "[00:01.00]parallel lyric" }
            }]
        }))
    });
    let mut profile = ApiProviderProfile::new(ApiProviderPreset::CustomOpenAiChatAudio);
    profile.base_url = base_url;
    profile.selected_model_id = "audio-chat-test".to_string();
    let items = (0..3)
        .map(|index| {
            let path = temporary.path().join(format!("batch-{index}.wav"));
            std::fs::write(&path, prepared_test_tone().bytes.clone()).expect("write batch audio");
            lyrics_core::song_queue::SongQueueItem::new(
                path,
                lyrics_core::song_metadata::SongMetadata::unknown_for_path(std::path::Path::new(
                    "batch.wav",
                )),
            )
        })
        .collect::<Vec<_>>();
    let runner = BatchRunnerHandle::new();
    let (sender, receiver) = async_channel::unbounded();
    assert!(runner.start_generation(
        items,
        profile,
        Some(test_key()),
        2,
        temporary.path().join("prepared"),
        sender,
    ));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    let mut events = Vec::new();
    while std::time::Instant::now() < deadline {
        while let Ok(event) = receiver.try_recv() {
            let finished = matches!(
                event,
                lyrics_runtime::batch::BatchEvent::BatchFinished { .. }
            );
            events.push(event);
            if finished {
                break;
            }
        }
        if events.iter().any(|event| {
            matches!(
                event,
                lyrics_runtime::batch::BatchEvent::BatchFinished { .. }
            )
        }) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let finish = events
        .iter()
        .find_map(|event| match event {
            lyrics_runtime::batch::BatchEvent::BatchFinished {
                cancelled,
                failed_count,
                completed_count,
                cancelled_count,
            } => Some((
                *cancelled,
                *failed_count,
                *completed_count,
                *cancelled_count,
            )),
            _ => None,
        })
        .expect("batch finish event");
    assert_eq!(finish, (false, 1, 2, 0));
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(
                event,
                lyrics_runtime::batch::BatchEvent::TranscriptionFinished { .. }
            ))
            .count(),
        2
    );
    assert!(events.iter().any(|event| matches!(
        event,
        lyrics_runtime::batch::BatchEvent::JobStatus {
            status: lyrics_core::song_queue::SongQueueStatus::Failed(message),
            ..
        } if message.contains("HTTP 401")
    )));
    assert_eq!(
        maximum_active_requests.load(std::sync::atomic::Ordering::SeqCst),
        2
    );
    server.join().expect("server thread");
}

#[test]
fn batch_cancellation_stops_completion_events_without_killing_runner() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let audio_path = write_test_audio(temporary.path());
    let (base_url, _requests, server) = start_mock_server(1, move |_| {
        std::thread::sleep(std::time::Duration::from_millis(500));
        json_response(json!({
            "choices": [{
                "message": { "content": "[00:01.00]late lyric" }
            }]
        }))
    });
    let mut profile = ApiProviderProfile::new(ApiProviderPreset::CustomOpenAiChatAudio);
    profile.base_url = base_url;
    profile.selected_model_id = "audio-chat-test".to_string();
    let item = lyrics_core::song_queue::SongQueueItem::new(
        audio_path,
        lyrics_core::song_metadata::SongMetadata::unknown_for_path(std::path::Path::new(
            "test-song.wav",
        )),
    );
    let song_id = item.id;
    let runner = BatchRunnerHandle::new();
    let (sender, receiver) = async_channel::unbounded();
    assert!(runner.start_generation(
        vec![item],
        profile,
        Some(test_key()),
        1,
        temporary.path().join("prepared"),
        sender,
    ));
    std::thread::sleep(std::time::Duration::from_millis(100));
    runner.cancel_batch();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
    let mut events = Vec::new();
    while std::time::Instant::now() < deadline {
        while let Ok(event) = receiver.try_recv() {
            let finished = matches!(
                event,
                lyrics_runtime::batch::BatchEvent::BatchFinished { .. }
            );
            events.push(event);
            if finished {
                break;
            }
        }
        if events.iter().any(|event| {
            matches!(
                event,
                lyrics_runtime::batch::BatchEvent::BatchFinished { .. }
            )
        }) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(events.iter().any(|event| matches!(
        event,
        lyrics_runtime::batch::BatchEvent::JobStatus {
            song_id: event_song_id,
            status: lyrics_core::song_queue::SongQueueStatus::Cancelled,
            ..
        } if *event_song_id == song_id
    )));
    assert!(!events.iter().any(|event| matches!(
        event,
        lyrics_runtime::batch::BatchEvent::TranscriptionFinished { .. }
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        lyrics_runtime::batch::BatchEvent::BatchFinished {
            cancelled: true,
            ..
        }
    )));
    server.join().expect("server thread");
}

#[test]
fn embedding_roundtrip_preserves_readable_lyrics_backup_and_sidecar() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let audio_path = write_test_audio(temporary.path());
    let lyrics = SyncedLyrics {
        detected_language: Some("auto".to_string()),
        lines: vec![
            SyncedLyricLine {
                id: Uuid::new_v4(),
                start_milliseconds: 1000,
                end_milliseconds: Some(2000),
                text: "roundtrip one".to_string(),
            },
            SyncedLyricLine {
                id: Uuid::new_v4(),
                start_milliseconds: 2500,
                end_milliseconds: Some(3500),
                text: "roundtrip two".to_string(),
            },
        ],
    };
    let preferences = ExportPreferences::default();
    let result = export_song_lyrics(
        &audio_path,
        &SongMetadata::unknown_for_path(&audio_path),
        &lyrics,
        &preferences,
    )
    .expect("embed lyrics");
    assert!(result
        .backup_path
        .as_ref()
        .is_some_and(|path| path.exists()));
    assert!(result.lrc_path.as_ref().is_some_and(|path| path.exists()));
    let inspection =
        lyrics_audio::audio_inspection::inspect_audio(&audio_path).expect("inspect embedded audio");
    let embedded = inspection
        .existing_embedded_lyrics
        .expect("embedded lyrics are readable");
    assert!(embedded.contains("roundtrip one"));
    assert!(embedded.contains("[00:01.00]"));
    let sidecar =
        std::fs::read_to_string(result.lrc_path.expect("sidecar path")).expect("read sidecar");
    assert_eq!(sidecar, format_lrc(&lyrics, None));
}

#[test]
fn multi_format_copy_embedding_preserves_sources_metadata_and_decodable_audio() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let output_directory = temporary.path().join("embedded-output");
    let fixtures = [
        ("mp3", include_bytes!("fixtures/fixture.mp3").as_slice()),
        ("flac", include_bytes!("fixtures/fixture.flac").as_slice()),
        ("ogg", include_bytes!("fixtures/fixture.ogg").as_slice()),
        ("m4a", include_bytes!("fixtures/fixture.m4a").as_slice()),
        ("wav", include_bytes!("fixtures/fixture.wav").as_slice()),
    ];
    let lyrics = parse_lrc("[00:00.104]first fixture line\n[00:00.304]第二行歌詞").expect("lyrics");
    let expected_lrc = format_lrc(&lyrics, None);
    for (extension, bytes) in fixtures {
        let source_path = temporary.path().join(format!("fixture.{extension}"));
        std::fs::write(&source_path, bytes).expect("write fixture");
        let original_bytes = std::fs::read(&source_path).expect("read original fixture");
        let preferences = ExportPreferences {
            embed_into_audio: true,
            audio_embedding_target: AudioEmbeddingTarget::WriteCopyToDirectory,
            output_directory: Some(output_directory.clone()),
            output_file_name_pattern: DEFAULT_OUTPUT_FILE_NAME_PATTERN.to_string(),
            create_backup_before_in_place_edit: false,
            write_lrc_files: true,
        };
        let result = export_song_lyrics(
            &source_path,
            &SongMetadata::unknown_for_path(&source_path),
            &lyrics,
            &preferences,
        )
        .unwrap_or_else(|error| panic!("embed {extension}: {error:#}"));
        assert_eq!(
            std::fs::read(&source_path).expect("reread source fixture"),
            original_bytes,
            "source {extension} changed"
        );
        let embedded_path = result
            .embedded_audio_path
            .clone()
            .unwrap_or_else(|| panic!("missing embedded output for {extension}"));
        assert!(embedded_path.exists());
        assert_ne!(embedded_path, source_path);
        assert_decodable_audio(&embedded_path, extension);
        let inspection = lyrics_audio::audio_inspection::inspect_audio(&embedded_path)
            .unwrap_or_else(|error| panic!("inspect {extension}: {error:#}"));
        assert_eq!(
            inspection.metadata.title.as_deref(),
            Some("Fixture Title"),
            "{extension} metadata after: {:?}",
            inspection.metadata
        );
        assert_eq!(
            inspection.metadata.artist.as_deref(),
            Some("Fixture Artist"),
            "{extension} metadata after: {:?}",
            inspection.metadata
        );
        let embedded = inspection
            .existing_embedded_lyrics
            .unwrap_or_else(|| panic!("missing embedded lyrics in {extension}"));
        assert!(embedded.contains("first fixture line"));
        assert!(embedded.contains("[00:00.10]"));
        let plain_tag = read_plain_lyrics_tag(&embedded_path)
            .unwrap_or_else(|| panic!("missing plain lyrics tag in {extension}"));
        assert_eq!(plain_tag.trim_end(), expected_lrc.trim_end());
        let sidecar = std::fs::read_to_string(
            result
                .lrc_path
                .unwrap_or_else(|| panic!("missing sidecar for {extension}")),
        )
        .expect("read sidecar");
        assert_eq!(sidecar, expected_lrc);
    }
}

#[test]
fn copy_embedding_uses_persistent_output_file_name_pattern_safely() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let source_path = temporary.path().join("source song.wav");
    std::fs::write(&source_path, prepared_test_tone().bytes.clone()).expect("write audio");
    let mut metadata = SongMetadata::unknown_for_path(&source_path);
    metadata.artist = Some("Example Artist".to_string());
    metadata.title = Some("Example Title".to_string());
    let lyrics = parse_lrc("[00:01.00]named output").expect("lyrics");
    let preferences = ExportPreferences {
        embed_into_audio: true,
        audio_embedding_target: AudioEmbeddingTarget::WriteCopyToDirectory,
        output_directory: Some(temporary.path().join("named-output")),
        output_file_name_pattern: "{artist} - {title}".to_string(),
        create_backup_before_in_place_edit: false,
        write_lrc_files: false,
    };
    assert!(output_file_name_pattern_is_valid(
        &preferences.output_file_name_pattern
    ));
    let legacy_preferences: ExportPreferences =
        serde_json::from_str("{}").expect("legacy embedding preferences deserialize");
    assert_eq!(
        legacy_preferences.output_file_name_pattern,
        DEFAULT_OUTPUT_FILE_NAME_PATTERN
    );
    assert!(!output_file_name_pattern_is_valid("{genre}"));
    assert!(!output_file_name_pattern_is_valid("bad/name"));
    assert_eq!(
        render_output_file_name("{artist} - {title}", &metadata, &source_path),
        "Example Artist - Example Title.wav"
    );
    let result = export_song_lyrics(&source_path, &metadata, &lyrics, &preferences)
        .expect("embed with naming pattern");
    assert_eq!(
        result
            .embedded_audio_path
            .expect("embedded output path")
            .file_name()
            .and_then(|name| name.to_str()),
        Some("Example Artist - Example Title.wav")
    );
    metadata.artist = Some("AC/DC: Live?".to_string());
    let sanitized = render_output_file_name("{artist} - {title}", &metadata, &source_path);
    assert!(!sanitized.contains(['/', '\\', ':', '?']));
    assert!(sanitized.ends_with(".wav"));
}

#[test]
fn copy_embedding_never_overwrites_same_named_outputs_and_checksum_validation_is_strict() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let first_dir = temporary.path().join("first");
    let second_dir = temporary.path().join("second");
    let output_dir = temporary.path().join("output");
    std::fs::create_dir_all(&first_dir).expect("first directory");
    std::fs::create_dir_all(&second_dir).expect("second directory");
    let first = first_dir.join("same-name.wav");
    let second = second_dir.join("same-name.wav");
    std::fs::write(&first, prepared_test_tone().bytes.clone()).expect("first audio");
    std::fs::write(&second, prepared_test_tone().bytes.clone()).expect("second audio");
    let lyrics = parse_lrc("[00:01.00]collision safe").expect("lyrics");
    let preferences = ExportPreferences {
        embed_into_audio: true,
        audio_embedding_target: AudioEmbeddingTarget::WriteCopyToDirectory,
        output_directory: Some(output_dir),
        output_file_name_pattern: DEFAULT_OUTPUT_FILE_NAME_PATTERN.to_string(),
        create_backup_before_in_place_edit: false,
        write_lrc_files: false,
    };
    let first_result = export_song_lyrics(
        &first,
        &SongMetadata::unknown_for_path(&first),
        &lyrics,
        &preferences,
    )
    .expect("first embed");
    let second_result = export_song_lyrics(
        &second,
        &SongMetadata::unknown_for_path(&second),
        &lyrics,
        &preferences,
    )
    .expect("second embed");
    let first_embedded_path = first_result
        .embedded_audio_path
        .expect("first embedded output path");
    let second_embedded_path = second_result
        .embedded_audio_path
        .expect("second embedded output path");
    assert_ne!(first_embedded_path, second_embedded_path);
    assert!(first_embedded_path.exists());
    assert!(second_embedded_path.exists());

    verify_download_integrity(10, 10, "abcdef", "ABCDEF").expect("valid checksum");
    assert!(verify_download_integrity(9, 10, "abcdef", "abcdef").is_err());
    assert!(verify_download_integrity(10, 10, "abcdef", "123456").is_err());
}

#[test]
fn updater_selects_newest_prerelease_asset_and_hard_rejects_tampered_downloads() {
    use sha2::{Digest, Sha256};
    let correct_payload = "verified-update-payload";
    let expected_hash = Sha256::digest(correct_payload.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let response_count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let asset_response_count = response_count.clone();
    let (asset_base_url, _asset_requests, asset_server) = start_mock_server(2, move |_| {
        let response_number =
            asset_response_count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let body = if response_number == 0 {
            correct_payload
        } else {
            "tampered-update-payload"
        };
        MockResponse {
            status: 200,
            body: body.to_string(),
            headers: Vec::new(),
        }
    });
    let asset_url = format!("{asset_base_url}/update.bin");
    let release_asset_url = asset_url.clone();
    let release_hash = expected_hash.clone();
    let release_size = correct_payload.len() as u64;
    let (release_base_url, release_requests, release_server) = start_mock_server(
        2,
        move |request| {
            let request_text = String::from_utf8_lossy(request);
            let host = request_text
                .lines()
                .find_map(|line| line.strip_prefix("host: "))
                .unwrap_or_default()
                .to_string();
            if request_text.starts_with("GET /releases") {
                return json_response(json!([
                    {
                        "tag_name": "0.0.1-alpha.1",
                        "prerelease": true,
                        "draft": false,
                        "body": "current",
                        "assets": [{ "name": "latest.json", "browser_download_url": format!("http://{host}/latest-alpha-1.json") }]
                    },
                    {
                        "tag_name": "0.0.1-alpha.2",
                        "prerelease": true,
                        "draft": false,
                        "body": "alpha 2",
                        "assets": [{ "name": "latest.json", "browser_download_url": format!("http://{host}/latest-alpha-2.json") }]
                    },
                    {
                        "tag_name": "0.0.1-beta.1",
                        "prerelease": true,
                        "draft": false,
                        "body": "beta notes",
                        "assets": [{ "name": "latest.json", "browser_download_url": format!("http://{host}/latest-beta.json") }]
                    }
                ]));
            }
            json_response(json!({
                "version": "0.0.1-beta.1",
                "prerelease": true,
                "published_at": "2026-01-01T00:00:00Z",
                "release_url": "https://github.com/Junxiao-Liao/lyrics-generator/releases/tag/0.0.1-beta.1",
                "notes": "beta notes",
                "assets": [
                    {
                        "platform": "linux",
                        "arch": "x86_64",
                        "distribution": "appimage",
                        "file_name": "update.bin",
                        "download_url": release_asset_url,
                        "sha256": release_hash,
                        "size_bytes": release_size
                    },
                    {
                        "platform": "linux",
                        "arch": "x86_64",
                        "distribution": "deb",
                        "file_name": "update.bin",
                        "download_url": release_asset_url,
                        "sha256": release_hash,
                        "size_bytes": release_size
                    },
                    {
                        "platform": "windows",
                        "arch": "x86_64",
                        "distribution": "installer",
                        "file_name": "update.bin",
                        "download_url": release_asset_url,
                        "sha256": release_hash,
                        "size_bytes": release_size
                    },
                    {
                        "platform": "macos",
                        "arch": "aarch64",
                        "distribution": "dmg",
                        "file_name": "update.bin",
                        "download_url": release_asset_url,
                        "sha256": release_hash,
                        "size_bytes": release_size
                    },
                    {
                        "platform": "macos",
                        "arch": "x86_64",
                        "distribution": "dmg",
                        "file_name": "update.bin",
                        "download_url": release_asset_url,
                        "sha256": release_hash,
                        "size_bytes": release_size
                    }
                ]
            }))
        },
    );
    let distribution = if cfg!(target_os = "windows") {
        UpdateDistribution::Installer
    } else if cfg!(target_os = "macos") {
        UpdateDistribution::Dmg
    } else {
        UpdateDistribution::AppImage
    };
    let update = check_for_updates_with_loopback_urls_for_testing(
        &format!("{release_base_url}/releases"),
        "0.0.1-alpha.1",
        true,
        None,
        distribution,
    )
    .expect("update check")
    .expect("available update");
    assert_eq!(update.version.to_string(), "0.0.1-beta.1");
    assert!(update.prerelease);
    let update_asset = update.asset.as_ref().expect("compatible update asset");
    assert_eq!(update_asset.file_name, "update.bin");
    assert_eq!(update_asset.download_url, asset_url);
    let first_release_request = release_requests.recv().expect("release list request");
    assert!(String::from_utf8_lossy(&first_release_request).starts_with("GET /releases"));
    let manifest_request = release_requests.recv().expect("manifest request");
    assert!(String::from_utf8_lossy(&manifest_request).starts_with("GET /latest-beta.json"));
    release_server.join().expect("release server");

    let temporary = tempfile::tempdir().expect("temporary directory");
    let mut progress_events = Vec::new();
    let download = download_and_verify_update_with_loopback_urls_for_testing(
        &update,
        &temporary.path().join("valid"),
        |downloaded, total| progress_events.push((downloaded, total)),
    )
    .expect("valid update download");
    assert_eq!(
        std::fs::read(&download.file_path).expect("read downloaded update"),
        correct_payload.as_bytes()
    );
    assert_eq!(
        download.file_path,
        temporary
            .path()
            .join("valid")
            .join("0.0.1-beta.1")
            .join("update.bin")
    );
    assert_eq!(
        progress_events.last().copied(),
        Some((correct_payload.len() as u64, correct_payload.len() as u64))
    );

    let tampered_dir = temporary.path().join("tampered");
    let error = download_and_verify_update_with_loopback_urls_for_testing(
        &update,
        &tampered_dir,
        |_, _| {},
    )
    .expect_err("tampered update must be rejected");
    assert!(format!("{error:#}").contains("checksum mismatch"));
    assert!(!tampered_dir
        .join("0.0.1-beta.1")
        .join("update.bin")
        .exists());
    assert!(!tampered_dir
        .join("0.0.1-beta.1")
        .join("update.bin.part")
        .exists());
    asset_server.join().expect("asset server");
}

#[test]
fn updater_falls_back_to_sha256sums_when_latest_manifest_is_missing() {
    let platform = if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    };
    let architecture = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x64"
    };
    let archive_extension = if cfg!(target_os = "windows") {
        "zip"
    } else {
        "tar.gz"
    };
    let asset_name = format!(
        "lyrics-generator-0.0.1-alpha.2-{platform}-{architecture}-portable.{archive_extension}"
    );
    let checksum = "a".repeat(64);
    let asset_name_in_release = asset_name.clone();
    let checksum_in_release = checksum.clone();
    let (release_base_url, release_requests, release_server) = start_mock_server(
        2,
        move |request| {
            let request_text = String::from_utf8_lossy(request);
            let host = request_text
                .lines()
                .find_map(|line| line.strip_prefix("host: "))
                .unwrap_or_default()
                .to_string();
            if request_text.starts_with("GET /releases") {
                return json_response(json!([
                    {
                        "tag_name": "0.0.1-alpha.2",
                        "prerelease": true,
                        "draft": false,
                        "body": "checksum fallback notes",
                        "assets": [
                            {
                                "name": "SHA256SUMS.txt",
                                "browser_download_url": format!("http://{host}/SHA256SUMS.txt"),
                                "size": 100
                            },
                            {
                                "name": asset_name_in_release,
                                "browser_download_url": format!("http://{host}/{asset_name_in_release}"),
                                "size": 12345
                            }
                        ]
                    }
                ]));
            }
            MockResponse {
                status: 200,
                body: format!("{checksum_in_release}  {asset_name_in_release}\n"),
                headers: Vec::new(),
            }
        },
    );
    let update = check_for_updates_with_loopback_urls_for_testing(
        &format!("{release_base_url}/releases"),
        "0.0.1-alpha.1",
        true,
        None,
        UpdateDistribution::Portable,
    )
    .expect("checksum fallback update check")
    .expect("available checksum fallback update");
    let asset = update.asset.as_ref().expect("inferred checksum asset");
    assert_eq!(asset.file_name, asset_name);
    assert_eq!(asset.distribution, "portable");
    assert_eq!(asset.sha256, checksum);
    assert_eq!(asset.size_bytes, 12345);
    assert_eq!(update.notes.as_deref(), Some("checksum fallback notes"));
    let first_request = release_requests.recv().expect("release list request");
    assert!(String::from_utf8_lossy(&first_request).starts_with("GET /releases"));
    let checksum_request = release_requests.recv().expect("checksum request");
    assert!(String::from_utf8_lossy(&checksum_request).starts_with("GET /SHA256SUMS.txt"));
    release_server.join().expect("release server");
}

#[test]
fn updater_without_compatible_asset_surfaces_manual_release_fallback() {
    let (release_base_url, _release_requests, release_server) = start_mock_server(
        2,
        move |request| {
            let request_text = String::from_utf8_lossy(request);
            let host = request_text
                .lines()
                .find_map(|line| line.strip_prefix("host: "))
                .unwrap_or_default()
                .to_string();
            if request_text.starts_with("GET /releases") {
                return json_response(json!([
                    {
                        "tag_name": "0.0.1-alpha.2",
                        "prerelease": true,
                        "draft": false,
                        "body": "manual fallback notes",
                        "html_url": "https://github.com/Junxiao-Liao/lyrics-generator/releases/tag/0.0.1-alpha.2",
                        "assets": [
                            {
                                "name": "SHA256SUMS.txt",
                                "browser_download_url": format!("http://{host}/SHA256SUMS.txt"),
                                "size": 2
                            }
                        ]
                    }
                ]));
            }
            MockResponse {
                status: 200,
                body: String::new(),
                headers: Vec::new(),
            }
        },
    );
    let update = check_for_updates_with_loopback_urls_for_testing(
        &format!("{release_base_url}/releases"),
        "0.0.1-alpha.1",
        true,
        None,
        UpdateDistribution::Portable,
    )
    .expect("manual fallback update check")
    .expect("manual fallback update");
    assert!(update.asset.is_none());
    assert_eq!(
        update.release_url,
        "https://github.com/Junxiao-Liao/lyrics-generator/releases/tag/0.0.1-alpha.2"
    );
    assert_eq!(update.notes.as_deref(), Some("manual fallback notes"));
    release_server.join().expect("release server");
}

#[test]
fn updater_rejects_unsafe_manifest_asset_file_names() {
    let (release_base_url, _release_requests, release_server) = start_mock_server(
        2,
        move |request| {
            let request_text = String::from_utf8_lossy(request);
            let host = request_text
                .lines()
                .find_map(|line| line.strip_prefix("host: "))
                .unwrap_or_default()
                .to_string();
            if request_text.starts_with("GET /releases") {
                return json_response(json!([
                    {
                        "tag_name": "0.0.1-alpha.2",
                        "prerelease": true,
                        "draft": false,
                        "body": "alpha 2",
                        "assets": [{ "name": "latest.json", "browser_download_url": format!("http://{host}/latest.json") }]
                    }
                ]));
            }
            json_response(json!({
                "version": "0.0.1-alpha.2",
                "prerelease": true,
                "release_url": "https://github.com/Junxiao-Liao/lyrics-generator/releases/tag/0.0.1-alpha.2",
                "notes": "alpha 2",
                "assets": [{
                    "platform": "linux",
                    "arch": "x86_64",
                    "distribution": "appimage",
                    "file_name": "../unsafe-update.bin",
                    "download_url": "https://objects.githubusercontent.com/update.bin",
                    "sha256": "abcdef",
                    "size_bytes": 1
                }]
            }))
        },
    );
    let distribution = if cfg!(target_os = "windows") {
        UpdateDistribution::Installer
    } else if cfg!(target_os = "macos") {
        UpdateDistribution::Dmg
    } else {
        UpdateDistribution::AppImage
    };
    let error = check_for_updates_with_loopback_urls_for_testing(
        &format!("{release_base_url}/releases"),
        "0.0.1-alpha.1",
        true,
        None,
        distribution,
    )
    .expect_err("unsafe update asset file name must be rejected");
    assert!(format!("{error:#}").contains("safe portable file name"));
    release_server.join().expect("release server");
}

#[test]
fn settings_v2_migration_preserves_export_preferences_and_api_key_mode() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let root = temporary.path().join("storage");
    let paths = AppPaths {
        storage_mode: StorageMode::Portable,
        config_dir: root.clone(),
        state_dir: root.clone(),
        data_dir: root.clone(),
        cache_dir: root.join("cache"),
        logs_dir: root.join("logs"),
        temp_audio_dir: root.join("cache").join("prepared-audio"),
        updates_dir: root.join("cache").join("updates"),
    };
    paths
        .ensure_directories()
        .expect("create settings directories");
    let output_directory = temporary.path().join("legacy-output");
    let legacy = json!({
        "schema_version": 2,
        "api_profiles": [{
            "id": Uuid::new_v4(),
            "display_name": "OpenRouter",
            "preset": "OpenRouter",
            "protocol": "OpenAiCompatibleChatAudio",
            "base_url": "https://openrouter.ai/api/v1",
            "selected_model_id": "audio-model",
            "request_timeout_seconds": 240,
            "store_key_in_keychain": false
        }],
        "embedding": {
            "output_mode": "WriteCopyToDirectory",
            "output_directory": output_directory,
            "output_file_name_pattern": "{artist} - {title}",
            "create_backup_before_in_place_edit": false,
            "also_write_lrc_sidecar": false
        },
        "playback_volume": 0.8,
        "max_concurrent_jobs": 3
    });
    std::fs::write(
        paths.settings_file(),
        serde_json::to_vec_pretty(&legacy).expect("serialize legacy settings"),
    )
    .expect("write legacy settings");
    let loaded = load_settings(&paths);
    assert!(loaded.warning.is_none());
    let settings = loaded.settings;
    assert_eq!(settings.schema_version, 4);
    assert_eq!(settings.ui.font_scale_percent, 100);
    let preferences = settings.export_preferences;
    assert!(preferences.embed_into_audio);
    assert_eq!(
        preferences.audio_embedding_target,
        AudioEmbeddingTarget::WriteCopyToDirectory
    );
    assert_eq!(preferences.output_directory, Some(output_directory));
    assert_eq!(preferences.output_file_name_pattern, "{artist} - {title}");
    assert!(!preferences.create_backup_before_in_place_edit);
    assert!(!preferences.write_lrc_files);
    assert_eq!(settings.playback_volume, 0.8);
    assert_eq!(settings.max_concurrent_jobs, 3);
    assert_eq!(
        settings.api_profiles[0].api_key_persistence,
        lyrics_core::api_provider::ApiKeyPersistenceMode::SessionOnly
    );
}

#[test]
fn timestamp_rounding_and_settings_recovery_are_safe() {
    assert_eq!(format_lrc_timestamp(59_996), "[01:00.00]");
    let lyrics = parse_lrc("[00:59.996]edge").expect("parse millisecond timestamp");
    assert_eq!(lyrics.lines[0].start_milliseconds, 59_996);
    assert_eq!(
        format_lrc_timestamp(lyrics.lines[0].start_milliseconds),
        "[01:00.00]"
    );
    let plain_text_lyrics = parse_lrc("[00:01.00]first line\n[00:02.00]\n[00:03.00]第二行歌詞")
        .expect("parse plain-text fixture");
    assert_eq!(
        format_plain_text(&plain_text_lyrics),
        "first line\n第二行歌詞"
    );
    let temporary = tempfile::tempdir().expect("temporary directory");
    std::env::set_var("LYRICS_CONFIG_DIR", temporary.path().join("config"));
    std::env::set_var("LYRICS_STATE_DIR", temporary.path().join("state"));
    std::env::set_var("LYRICS_DATA_DIR", temporary.path().join("data"));
    std::env::set_var("LYRICS_CACHE_DIR", temporary.path().join("cache"));
    let paths = AppPaths::resolve().expect("paths");
    paths.ensure_directories().expect("create directories");
    save_settings(&paths, &AppSettings::default()).expect("save valid settings");
    std::fs::write(paths.settings_file(), b"{not valid json").expect("write corrupt settings");
    let loaded = load_settings(&paths);
    assert!(loaded.warning.is_some());
    assert!(loaded
        .warning
        .and_then(|warning| warning.corrupt_backup_path)
        .is_some_and(|path| path.exists()));
    std::env::remove_var("LYRICS_CONFIG_DIR");
    std::env::remove_var("LYRICS_STATE_DIR");
    std::env::remove_var("LYRICS_DATA_DIR");
    std::env::remove_var("LYRICS_CACHE_DIR");

    assert!(
        lyrics_runtime::http::endpoint_url("http://example.com/v1", "chat/completions").is_err()
    );
    assert!(
        lyrics_runtime::http::endpoint_url("http://127.0.0.1:8080/v1", "chat/completions").is_ok()
    );
    assert!(
        lyrics_runtime::http::endpoint_url("https://example.com/v1", "chat/completions").is_ok()
    );

    let executable = std::env::current_exe().expect("current test executable");
    let executable_dir = executable.parent().expect("test executable directory");
    let marker_path = executable_dir.join("portable");
    let data_path = executable_dir.join("data");
    std::fs::create_dir_all(&data_path).expect("create stray data directory");
    assert!(!lyrics_storage::app_paths::portable_marker_exists_next_to_executable());
    std::fs::write(&marker_path, b"").expect("create portable marker");
    assert!(lyrics_storage::app_paths::portable_marker_exists_next_to_executable());
    let portable_paths = AppPaths::resolve().expect("portable paths");
    assert_eq!(
        portable_paths.storage_mode,
        lyrics_storage::app_paths::StorageMode::Portable
    );
    assert_eq!(portable_paths.config_dir, data_path);
    std::fs::remove_file(&marker_path).expect("remove portable marker");
    std::fs::remove_dir(&data_path).expect("remove stray data directory");
}

fn read_plain_lyrics_tag(path: &std::path::Path) -> Option<String> {
    use lofty::file::TaggedFileExt;
    use lofty::tag::ItemKey;
    let tagged_file = lofty::probe::Probe::open(path)
        .ok()?
        .guess_file_type()
        .ok()?
        .read()
        .ok()?;
    let tag = tagged_file
        .primary_tag()
        .or_else(|| tagged_file.first_tag())?;
    tag.get_string(ItemKey::Lyrics)
        .or_else(|| tag.get_string(ItemKey::UnsyncLyrics))
        .map(ToOwned::to_owned)
}

fn assert_decodable_audio(path: &std::path::Path, extension: &str) {
    use symphonia::core::codecs::DecoderOptions;
    use symphonia::core::errors::Error as SymphoniaError;
    use symphonia::core::formats::FormatOptions;
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;
    use symphonia::core::probe::Hint;
    let file = std::fs::File::open(path).expect("open embedded fixture");
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    hint.with_extension(extension);
    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            stream,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .expect("probe embedded fixture");
    let mut format = probed.format;
    let track = format.default_track().expect("embedded fixture track");
    let track_id = track.id;
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .expect("embedded fixture decoder");
    let mut decoded_packets = 0usize;
    loop {
        let packet = match format.next_packet() {
            Ok(packet) => packet,
            Err(SymphoniaError::IoError(error))
                if error.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break
            }
            Err(error) => panic!("demux embedded fixture: {error}"),
        };
        if packet.track_id() != track_id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(_) => decoded_packets += 1,
            Err(SymphoniaError::DecodeError(_)) => {}
            Err(error) => panic!("decode embedded fixture: {error}"),
        }
    }
    assert!(decoded_packets > 0, "no packets decoded for {extension}");
}

fn pcm_wave_bytes(data_size: usize, sample_rate: u32, channels: u16) -> Vec<u8> {
    let block_align = channels * 2;
    let byte_rate = sample_rate * u32::from(block_align);
    let data_size = data_size - (data_size % usize::from(block_align));
    let mut bytes = Vec::with_capacity(data_size + 44);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36_u32 + data_size as u32).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16_u32.to_le_bytes());
    bytes.extend_from_slice(&1_u16.to_le_bytes());
    bytes.extend_from_slice(&channels.to_le_bytes());
    bytes.extend_from_slice(&sample_rate.to_le_bytes());
    bytes.extend_from_slice(&byte_rate.to_le_bytes());
    bytes.extend_from_slice(&block_align.to_le_bytes());
    bytes.extend_from_slice(&16_u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&(data_size as u32).to_le_bytes());
    bytes.resize(data_size + 44, 0);
    let frame_count = data_size / usize::from(block_align);
    for frame_index in 0..frame_count {
        let sample = ((frame_index as f32 / sample_rate as f32 * 440.0 * std::f32::consts::TAU)
            .sin()
            * i16::MAX as f32
            * 0.25) as i16;
        for channel in 0..usize::from(channels) {
            let offset = 44 + frame_index * usize::from(block_align) + channel * 2;
            bytes[offset..offset + 2].copy_from_slice(&sample.to_le_bytes());
        }
    }
    bytes
}

#[test]
fn openai_reasoning_stream_batch_separates_reasoning_and_reports_diagnostics() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let audio_path = write_test_audio(temporary.path());
    let (base_url, requests, server) = start_streaming_mock_server(1, move |_, stream| {
        write_sse_headers(stream);
        write_sse_comment(stream, "OPENROUTER PROCESSING");
        write_sse_payload(
            stream,
            &json!({
                "choices": [{
                    "delta": {
                        "reasoning_details": [
                            { "type": "reasoning.summary", "summary": "summary decoy " }
                        ]
                    }
                }]
            })
            .to_string(),
        );
        write_sse_payload(
            stream,
            &json!({
                "choices": [{
                    "delta": { "reasoning": "thinking [00:00.00] decoy " }
                }]
            })
            .to_string(),
        );
        write_sse_payload(
            stream,
            &json!({
                "choices": [{
                    "delta": { "reasoning_content": "more reasoning [00:00.10] decoy\n" }
                }]
            })
            .to_string(),
        );
        write_sse_payload(
            stream,
            &json!({
                "choices": [{
                    "delta": {
                        "reasoning_details": [
                            { "type": "reasoning.text", "text": "details [00:00.20] decoy" },
                            { "type": "reasoning.encrypted", "encrypted": "blob" }
                        ]
                    }
                }]
            })
            .to_string(),
        );
        write_sse_payload(
            stream,
            &json!({
                "choices": [{
                    "delta": { "content": "[00:01.00]real " }
                }]
            })
            .to_string(),
        );
        write_sse_payload(
            stream,
            &json!({
                "choices": [{
                    "delta": { "reasoning": "reasoning after first answer [00:00.30] decoy" }
                }]
            })
            .to_string(),
        );
        write_sse_payload(
            stream,
            &json!({
                "choices": [{
                    "delta": { "content": "lyric\n[00:02.00]second real" },
                    "finish_reason": "stop"
                }]
            })
            .to_string(),
        );
        write_sse_payload(stream, "[DONE]");
    });
    let mut profile = ApiProviderProfile::new(ApiProviderPreset::OpenRouter);
    profile.base_url = base_url;
    profile.selected_model_id = "reasoning-audio-test".to_string();
    let item = SongQueueItem::new(
        audio_path,
        SongMetadata::unknown_for_path(std::path::Path::new("reasoning.wav")),
    );
    let runner = BatchRunnerHandle::new();
    let (sender, receiver) = async_channel::unbounded();
    assert!(runner.start_generation(
        vec![item],
        profile,
        Some(test_key()),
        1,
        temporary.path().join("prepared"),
        sender,
    ));
    let events = collect_batch_events(&receiver);
    let thinking_position = events
        .iter()
        .position(|event| {
            matches!(
                event,
                BatchEvent::JobStatus {
                    status: SongQueueStatus::Thinking,
                    ..
                }
            )
        })
        .expect("thinking status event");
    let streaming_position = events
        .iter()
        .position(|event| {
            matches!(
                event,
                BatchEvent::JobStatus {
                    status: SongQueueStatus::StreamingLyrics,
                    ..
                }
            )
        })
        .expect("streaming status event");
    assert!(thinking_position < streaming_position);
    let transcript_blocks = reconstructed_transcript_blocks(&events);
    assert_eq!(
        transcript_blocks,
        vec![
            (
                None,
                GenerationTranscriptBlockKind::ProviderReasoning,
                true,
                "summary decoy ".to_string()
            ),
            (
                None,
                GenerationTranscriptBlockKind::ProviderReasoning,
                false,
                "thinking [00:00.00] decoy more reasoning [00:00.10] decoy\ndetails [00:00.20] decoy"
                    .to_string()
            ),
            (
                None,
                GenerationTranscriptBlockKind::ProviderAnswer,
                false,
                "[00:01.00]real ".to_string()
            ),
            (
                None,
                GenerationTranscriptBlockKind::ProviderReasoning,
                false,
                "reasoning after first answer [00:00.30] decoy".to_string()
            ),
            (
                None,
                GenerationTranscriptBlockKind::ProviderAnswer,
                false,
                "lyric\n[00:02.00]second real".to_string()
            )
        ]
    );
    assert!(!transcript_blocks
        .iter()
        .any(|(_, _, _, text)| text.contains("blob")));
    let lyrics_text = events
        .iter()
        .filter_map(|event| match event {
            BatchEvent::PartialLyricsDelta { chunk, .. } => Some(chunk.as_str()),
            _ => None,
        })
        .collect::<String>();
    assert!(lyrics_text.contains("[00:01.00]real lyric"));
    assert!(!lyrics_text.contains("decoy"));
    let finished_lyrics = events
        .iter()
        .find_map(|event| match event {
            BatchEvent::TranscriptionFinished { lyrics, .. } => Some(lyrics),
            _ => None,
        })
        .expect("finished lyrics event");
    assert_eq!(finished_lyrics.lines.len(), 2);
    assert_eq!(finished_lyrics.lines[0].text, "real lyric");
    assert_eq!(finished_lyrics.lines[1].text, "second real");
    let diagnostics = events
        .iter()
        .filter_map(|event| match event {
            BatchEvent::GenerationDiagnosticsUpdated { diagnostics, .. } => Some(diagnostics),
            _ => None,
        })
        .next_back()
        .expect("generation diagnostics event");
    assert_eq!(diagnostics.finish_reason.as_deref(), Some("stop"));
    assert_eq!(diagnostics.prepared_format, "wav");
    assert!(diagnostics.prepared_size_bytes > 0);
    assert_eq!(diagnostics.prepared_sample_rate_hz, Some(16_000));
    assert!(diagnostics.passed_through_original);
    let request = requests.recv().expect("recorded reasoning request");
    let body = request_body_json(&request);
    assert!(body.get("temperature").is_none());
    server.join().expect("reasoning streaming server");
}

#[test]
fn repetitive_answer_text_split_across_irregular_sse_deltas_is_preserved_exactly_once() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let audio_path = write_test_audio(temporary.path());
    let repeated_phrase = "01:00.70 - 00:50.40 =";
    let answer_chunks = [
        "01:",
        "00.70 - 00:50.40 =\n",
        "01",
        ":00.70 - 00:50.40",
        " =\n01:00.70 - 00:50.40 =\n",
        "[00:01.00]real lyric",
    ];
    let (base_url, _requests, server) = start_streaming_mock_server(1, move |_, stream| {
        write_sse_headers(stream);
        for chunk in answer_chunks {
            write_openai_sse_delta(stream, chunk);
        }
        write_sse_payload(
            stream,
            &json!({
                "choices": [{
                    "delta": {},
                    "finish_reason": "stop"
                }]
            })
            .to_string(),
        );
        write_sse_payload(stream, "[DONE]");
    });
    let mut profile = ApiProviderProfile::new(ApiProviderPreset::CustomOpenAiChatAudio);
    profile.base_url = base_url;
    profile.selected_model_id = "repetition-test".to_string();
    let item = SongQueueItem::new(
        audio_path,
        SongMetadata::unknown_for_path(std::path::Path::new("repetition.wav")),
    );
    let runner = BatchRunnerHandle::new();
    let (sender, receiver) = async_channel::unbounded();
    assert!(runner.start_generation(
        vec![item],
        profile,
        Some(test_key()),
        1,
        temporary.path().join("prepared"),
        sender,
    ));
    let events = collect_batch_events(&receiver);
    let transcript_blocks = reconstructed_transcript_blocks(&events);
    assert_eq!(transcript_blocks.len(), 1);
    assert_eq!(
        transcript_blocks[0].1,
        GenerationTranscriptBlockKind::ProviderAnswer
    );
    let transcript_text = &transcript_blocks[0].3;
    assert_eq!(transcript_text.matches(repeated_phrase).count(), 3);
    assert_eq!(
        *transcript_text,
        "01:00.70 - 00:50.40 =\n01:00.70 - 00:50.40 =\n01:00.70 - 00:50.40 =\n[00:01.00]real lyric"
    );
    let partial_text = events
        .iter()
        .filter_map(|event| match event {
            BatchEvent::PartialLyricsDelta { chunk, .. } => Some(chunk.as_str()),
            BatchEvent::PartialLyricsSnapshot { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<String>();
    assert_eq!(partial_text, *transcript_text);
    let finished_lyrics = events
        .iter()
        .find_map(|event| match event {
            BatchEvent::TranscriptionFinished { lyrics, .. } => Some(lyrics),
            _ => None,
        })
        .expect("finished lyrics event");
    assert_eq!(finished_lyrics.lines.len(), 1);
    assert_eq!(finished_lyrics.lines[0].text, "real lyric");
    server.join().expect("repetition streaming server");
}

#[test]
fn gemini_thought_parts_are_separated_and_default_sampling_is_used() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let audio_path = write_test_audio(temporary.path());
    let prepared = prepare_audio_for_upload(
        &audio_path,
        lyrics_core::api_provider::AudioApiProtocol::GoogleGeminiNative,
        temporary.path(),
    )
    .expect("prepare audio");
    let (base_url, requests, server) = start_streaming_mock_server(1, move |_, stream| {
        write_sse_headers(stream);
        write_sse_payload(
            stream,
            &json!({
                "candidates": [{
                    "content": {
                        "parts": [{ "text": "thinking [00:01.00] draft", "thought": true }]
                    }
                }]
            })
            .to_string(),
        );
        write_sse_payload(
            stream,
            &json!({
                "candidates": [{
                    "content": {
                        "parts": [{ "text": "[00:05.00]Real lyric" }]
                    },
                    "finishReason": "STOP"
                }]
            })
            .to_string(),
        );
        write_sse_payload(stream, "[DONE]");
    });
    let mut profile = ApiProviderProfile::new(ApiProviderPreset::CustomGemini);
    profile.base_url = base_url;
    profile.selected_model_id = "gemini-thinking-test".to_string();
    let key = test_key();
    let mut reasoning = String::new();
    let mut content = String::new();
    let mut finish_reasons = Vec::new();
    let lyrics = {
        let mut event_callback = |event: StreamEvent<'_>| match event {
            StreamEvent::TranscriptChunk { kind, text, .. } => {
                if kind == GenerationTranscriptBlockKind::ProviderReasoning {
                    reasoning.push_str(text);
                }
            }
            StreamEvent::PartialLyricsDelta(chunk) => content.push_str(chunk),
            StreamEvent::PartialLyricsSnapshot(_) => {}
            StreamEvent::FinishReason(reason) => finish_reasons.push(reason.to_string()),
            StreamEvent::ChunkProgress { .. } => {}
        };
        let event_callback: &mut StreamEventHandler<'_> = &mut event_callback;
        transcribe_audio(
            &profile,
            Some(&key),
            &prepared,
            None,
            None,
            None,
            Some(event_callback),
        )
        .expect("Gemini thought-separated transcription")
    };
    assert_eq!(lyrics.lines.len(), 1);
    assert_eq!(lyrics.lines[0].text, "Real lyric");
    assert_eq!(lyrics.lines[0].start_milliseconds, 5_000);
    assert!(reasoning.contains("thinking [00:01.00] draft"));
    assert!(content.contains("[00:05.00]Real lyric"));
    assert!(!content.contains("draft"));
    assert_eq!(finish_reasons, vec!["STOP".to_string()]);
    let request = requests.recv().expect("recorded Gemini request");
    let body = request_body_json(&request);
    assert!(body.pointer("/generationConfig/temperature").is_none());
    server.join().expect("Gemini thought streaming server");
}

#[test]
fn reasoning_only_length_finish_returns_actionable_diagnostic_error() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let audio_path = write_test_audio(temporary.path());
    let prepared = prepare_audio_for_upload(
        &audio_path,
        lyrics_core::api_provider::AudioApiProtocol::OpenAiCompatibleChatAudio,
        temporary.path(),
    )
    .expect("prepare audio");
    let (base_url, _requests, server) = start_streaming_mock_server(1, move |_, stream| {
        write_sse_headers(stream);
        write_sse_payload(
            stream,
            &json!({
                "choices": [{
                    "delta": { "reasoning": "analysis only [00:00.00] decoy" },
                    "finish_reason": "length"
                }]
            })
            .to_string(),
        );
        write_sse_payload(stream, "[DONE]");
    });
    let mut profile = ApiProviderProfile::new(ApiProviderPreset::CustomOpenAiChatAudio);
    profile.base_url = base_url;
    profile.selected_model_id = "reasoning-only-test".to_string();
    let error = transcribe_audio(
        &profile,
        Some(&test_key()),
        &prepared,
        None,
        None,
        None,
        None,
    )
    .expect_err("reasoning-only response must fail");
    let message = format!("{error:#}");
    assert!(message.contains("model finished reasoning without emitting lyrics"));
    assert!(message.contains("length"));
    server.join().expect("reasoning-only streaming server");
}

#[test]
fn openai_generation_hints_are_transmitted_and_empty_hints_stay_clean() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let audio_path = write_test_audio(temporary.path());
    let prepared = prepare_audio_for_upload(
        &audio_path,
        lyrics_core::api_provider::AudioApiProtocol::OpenAiCompatibleChatAudio,
        temporary.path(),
    )
    .expect("prepare audio");
    let (base_url, requests, server) = start_mock_server(2, move |_| {
        json_response(json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": "[00:01.00]hinted lyric"
                }
            }]
        }))
    });
    let mut profile = ApiProviderProfile::new(ApiProviderPreset::CustomOpenAiChatAudio);
    profile.base_url = base_url;
    profile.selected_model_id = "hinted-audio-test".to_string();
    let mut metadata = SongMetadata::unknown_for_path(&audio_path);
    metadata.title = Some("星海合唱".to_string());
    metadata.artist = Some("Example Artist".to_string());
    let hints = SongGenerationHints {
        language_hint: LanguageScriptHint::SimplifiedChinese,
        include_track_metadata: true,
        reference_lyrics: Some("歲月無聲\n風雨中抱緊自由".to_string()),
        timestamp_alignment_mode: TimestampAlignmentMode::Auto,
        snap_timestamps_to_onsets: false,
    };
    let key = test_key();
    transcribe_audio(
        &profile,
        Some(&key),
        &prepared,
        Some(&hints),
        Some(&metadata),
        None,
        None,
    )
    .expect("hinted chat transcription");
    transcribe_audio(
        &profile,
        Some(&key),
        &prepared,
        Some(&SongGenerationHints::default()),
        Some(&metadata),
        None,
        None,
    )
    .expect("unhinted chat transcription");
    let hinted_request = requests.recv().expect("hinted request");
    let hinted_body = request_body_json(&hinted_request);
    let hinted_prompt = hinted_body
        .pointer("/messages/1/content/0/text")
        .and_then(|value| value.as_str())
        .expect("OpenAI user prompt");
    assert!(hinted_prompt.contains("OUTPUT REQUIREMENTS (MUST FOLLOW)"));
    assert_eq!(
        hinted_prompt
            .matches(
                "Write all Chinese lyrics strictly in Simplified Chinese characters (zh-Hans, 简体中文)"
            )
            .count(),
        1
    );
    assert!(
        hinted_prompt.contains("strict precedence over the script used in the reference lyrics")
    );
    assert!(hinted_prompt.contains("REFERENCE MATERIAL (REFERENCE ONLY"));
    assert!(hinted_prompt.contains("Track metadata context"));
    assert!(hinted_prompt.contains("title=星海合唱"));
    assert!(hinted_prompt.contains("artist=Example Artist"));
    assert_eq!(
        hinted_prompt
            .matches("--- BEGIN REFERENCE LYRICS ---")
            .count(),
        1
    );
    assert!(hinted_prompt.contains("歲月無聲\n風雨中抱緊自由"));
    assert_eq!(
        hinted_prompt
            .matches("--- END REFERENCE LYRICS ---")
            .count(),
        1
    );
    assert!(!hinted_prompt.contains("Preserve the exact script"));
    let unhinted_request = requests.recv().expect("unhinted request");
    let unhinted_body = request_body_json(&unhinted_request);
    let unhinted_prompt = unhinted_body
        .pointer("/messages/1/content/0/text")
        .and_then(|value| value.as_str())
        .expect("clean OpenAI user prompt");
    assert!(!unhinted_prompt.contains("Track metadata context"));
    assert!(!unhinted_prompt.contains("BEGIN REFERENCE LYRICS"));
    assert!(!unhinted_prompt.contains("Write all Chinese lyrics strictly"));
    assert!(!unhinted_prompt.contains("星海合唱"));
    server.join().expect("OpenAI hints server");
}

#[test]
fn gemini_generation_hints_are_transmitted_and_empty_hints_stay_clean() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let audio_path = write_test_audio(temporary.path());
    let prepared = prepare_audio_for_upload(
        &audio_path,
        lyrics_core::api_provider::AudioApiProtocol::GoogleGeminiNative,
        temporary.path(),
    )
    .expect("prepare audio");
    let (base_url, requests, server) = start_mock_server(2, move |_| {
        json_response(json!({
            "candidates": [{
                "content": {
                    "parts": [{ "text": "[00:01.00]hinted lyric" }]
                }
            }]
        }))
    });
    let mut profile = ApiProviderProfile::new(ApiProviderPreset::CustomGemini);
    profile.base_url = base_url;
    profile.selected_model_id = "gemini-hinted-test".to_string();
    let mut metadata = SongMetadata::unknown_for_path(&audio_path);
    metadata.title = Some("星海合唱".to_string());
    metadata.artist = Some("Example Artist".to_string());
    let hints = SongGenerationHints {
        language_hint: LanguageScriptHint::SimplifiedChinese,
        include_track_metadata: true,
        reference_lyrics: Some("歲月無聲\n風雨中抱緊自由".to_string()),
        timestamp_alignment_mode: TimestampAlignmentMode::Auto,
        snap_timestamps_to_onsets: false,
    };
    let key = test_key();
    transcribe_audio(
        &profile,
        Some(&key),
        &prepared,
        Some(&hints),
        Some(&metadata),
        None,
        None,
    )
    .expect("hinted Gemini transcription");
    transcribe_audio(
        &profile,
        Some(&key),
        &prepared,
        Some(&SongGenerationHints::default()),
        Some(&metadata),
        None,
        None,
    )
    .expect("unhinted Gemini transcription");
    let hinted_request = requests.recv().expect("hinted Gemini request");
    let hinted_body = request_body_json(&hinted_request);
    let hinted_prompt = hinted_body
        .pointer("/contents/0/parts/0/text")
        .and_then(|value| value.as_str())
        .expect("Gemini prompt");
    assert!(hinted_prompt.contains("OUTPUT REQUIREMENTS (MUST FOLLOW)"));
    assert_eq!(
        hinted_prompt
            .matches(
                "Write all Chinese lyrics strictly in Simplified Chinese characters (zh-Hans, 简体中文)"
            )
            .count(),
        1
    );
    assert!(
        hinted_prompt.contains("strict precedence over the script used in the reference lyrics")
    );
    assert!(hinted_prompt.contains("REFERENCE MATERIAL (REFERENCE ONLY"));
    assert!(hinted_prompt.contains("title=星海合唱"));
    assert!(hinted_prompt.contains("artist=Example Artist"));
    assert!(hinted_prompt.contains("--- BEGIN REFERENCE LYRICS ---"));
    assert!(hinted_prompt.contains("歲月無聲\n風雨中抱緊自由"));
    assert!(!hinted_prompt.contains("Preserve the exact script"));
    let unhinted_request = requests.recv().expect("unhinted Gemini request");
    let unhinted_body = request_body_json(&unhinted_request);
    let unhinted_prompt = unhinted_body
        .pointer("/contents/0/parts/0/text")
        .and_then(|value| value.as_str())
        .expect("clean Gemini prompt");
    assert!(!unhinted_prompt.contains("Track metadata context"));
    assert!(!unhinted_prompt.contains("BEGIN REFERENCE LYRICS"));
    assert!(!unhinted_prompt.contains("Write all Chinese lyrics strictly"));
    assert!(!unhinted_prompt.contains("星海合唱"));
    server.join().expect("Gemini hints server");
}

#[test]
fn transcription_api_maps_language_hints_to_multipart_language_field() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let audio_path = write_test_audio(temporary.path());
    let prepared = prepare_audio_for_upload(
        &audio_path,
        lyrics_core::api_provider::AudioApiProtocol::OpenAiCompatibleTranscription,
        temporary.path(),
    )
    .expect("prepare audio");
    let (base_url, requests, server) = start_mock_server(4, move |_| {
        json_response(json!({
            "text": "hinted transcription",
            "segments": [
                { "start": 0.0, "end": 1.0, "text": "hinted transcription" }
            ]
        }))
    });
    let mut profile = ApiProviderProfile::new(ApiProviderPreset::CustomOpenAiTranscription);
    profile.base_url = base_url;
    profile.selected_model_id = "language-hint-transcription-test".to_string();
    let key = test_key();
    for language_hint in [
        LanguageScriptHint::SimplifiedChinese,
        LanguageScriptHint::Japanese,
    ] {
        let hints = SongGenerationHints {
            language_hint,
            include_track_metadata: false,
            reference_lyrics: Some("歲月無聲\n風雨中抱緊自由".to_string()),
            timestamp_alignment_mode: TimestampAlignmentMode::Auto,
            snap_timestamps_to_onsets: false,
        };
        transcribe_audio(
            &profile,
            Some(&key),
            &prepared,
            Some(&hints),
            None,
            None,
            None,
        )
        .expect("language hinted transcription");
    }
    for expected_language in ["zh", "ja"] {
        let request = requests.recv().expect("language hinted multipart request");
        assert_eq!(
            multipart_form_field(&request, "language").as_deref(),
            Some(expected_language)
        );
        let prompt = multipart_form_field(&request, "prompt").expect("multipart prompt hint");
        assert_eq!(prompt.matches("Output requirement:").count(), 1);
        assert!(prompt.contains("歲月無聲"));
    }
    let auto_detect_hints = SongGenerationHints {
        reference_lyrics: Some("歲月無聲".to_string()),
        ..SongGenerationHints::default()
    };
    transcribe_audio(
        &profile,
        Some(&key),
        &prepared,
        Some(&auto_detect_hints),
        None,
        None,
        None,
    )
    .expect("auto-detect hinted transcription");
    let auto_detect_request = requests.recv().expect("auto-detect multipart request");
    assert_eq!(multipart_form_field(&auto_detect_request, "language"), None);
    let auto_detect_prompt =
        multipart_form_field(&auto_detect_request, "prompt").expect("auto-detect prompt");
    assert!(auto_detect_prompt.contains("歲月無聲"));
    assert!(!auto_detect_prompt.contains("Output requirement:"));
    let long_reference_hints = SongGenerationHints {
        language_hint: LanguageScriptHint::SimplifiedChinese,
        reference_lyrics: Some("很".repeat(2_000)),
        ..SongGenerationHints::default()
    };
    transcribe_audio(
        &profile,
        Some(&key),
        &prepared,
        Some(&long_reference_hints),
        None,
        None,
        None,
    )
    .expect("long reference hinted transcription");
    let capped_request = requests.recv().expect("capped multipart request");
    let capped_prompt = multipart_form_field(&capped_request, "prompt").expect("capped prompt");
    assert!(capped_prompt.chars().count() <= 1_000);
    server.join().expect("language hint transcription server");
}

#[test]
fn audio_activity_anchors_feed_prompts_and_conservative_onset_snapping() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let audio_path = write_deterministic_wav(
        temporary.path(),
        "activity.wav",
        11_000,
        &[(2_000, 5_000, 880.0), (8_000, 11_000, 660.0)],
    );
    let activity = analyze_audio_activity(&audio_path).expect("analyze audio activity");
    assert_eq!(activity.duration_milliseconds, 11_000);
    assert_eq!(activity.active_regions.len(), 2);
    assert!(
        activity.active_regions[0]
            .start_milliseconds
            .abs_diff(2_000)
            <= 250
    );
    assert!(activity.active_regions[0].end_milliseconds.abs_diff(5_000) <= 250);
    assert!(
        activity.active_regions[1]
            .start_milliseconds
            .abs_diff(8_000)
            <= 250
    );
    assert!(activity.active_regions[1].end_milliseconds.abs_diff(11_000) <= 250);
    for expected_onset in [2_000_u64, 8_000_u64] {
        assert!(activity
            .onset_milliseconds
            .iter()
            .any(|onset| onset.abs_diff(expected_onset) <= 250));
    }
    let prepared = prepare_audio_for_upload(
        &audio_path,
        lyrics_core::api_provider::AudioApiProtocol::OpenAiCompatibleChatAudio,
        temporary.path(),
    )
    .expect("prepare activity audio");
    let (base_url, requests, server) = start_mock_server(1, move |_| {
        json_response(json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": "[00:02.00]activity lyric"
                }
            }]
        }))
    });
    let mut profile = ApiProviderProfile::new(ApiProviderPreset::CustomOpenAiChatAudio);
    profile.base_url = base_url;
    profile.selected_model_id = "activity-anchor-test".to_string();
    transcribe_audio_with_context(
        &profile,
        Some(&test_key()),
        &prepared,
        TranscriptionContext {
            audio_activity: Some(&activity),
            ..TranscriptionContext::default()
        },
        None,
        None,
    )
    .expect("activity anchor transcription");
    let request = requests.recv().expect("activity anchor request");
    let prompt = openai_user_prompt_from_request(&request);
    assert!(prompt.contains("AUDIO TIMING ANCHORS (REFERENCE ONLY)"));
    assert!(prompt.contains("00:02."));
    assert!(prompt.contains("00:05."));
    assert!(prompt.contains("00:08."));
    assert!(prompt.contains("00:11."));
    server.join().expect("activity anchor server");

    let target_onset = activity
        .onset_milliseconds
        .iter()
        .copied()
        .find(|onset| (2_250..=2_350).contains(onset))
        .expect("deterministic internal onset");
    let lyrics = SyncedLyrics {
        detected_language: None,
        lines: vec![
            test_lyric_line(target_onset + 120, "near onset"),
            test_lyric_line(target_onset + 180, "ordering protected"),
            test_lyric_line(6_000, "too far"),
        ],
    };
    let snapped = snap_timestamps_to_onsets(&lyrics, &activity.onset_milliseconds, 350);
    assert_eq!(snapped.lines[0].start_milliseconds, target_onset);
    assert_eq!(snapped.lines[1].start_milliseconds, target_onset + 180);
    assert_eq!(snapped.lines[2].start_milliseconds, 6_000);
    assert!(snapped.lines[0].start_milliseconds < snapped.lines[1].start_milliseconds);
}

#[test]
fn chunked_auto_alignment_requests_windows_stitches_overlap_and_reports_progress() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let audio_path = write_deterministic_wav(
        temporary.path(),
        "chunked.wav",
        130_000,
        &[
            (0, 47_000, 880.0),
            (53_000, 95_000, 760.0),
            (105_000, 130_000, 660.0),
        ],
    );
    let (base_url, requests, server) = start_streaming_mock_server(3, move |request, stream| {
        let prompt = openai_user_prompt_from_request(request);
        let content = if prompt.contains("Window 1/3") {
            "[00:10.00]chunk one unique\n[00:12.00]chunk one unique\n[00:48.00]shared boundary line"
        } else if prompt.contains("Window 2/3") {
            "[00:02.20]shared boundary line\n[00:10.00]middle lyric\n[00:53.50]shared end boundary"
        } else if prompt.contains("Window 3/3") {
            "[00:03.40]shared end boundary\n[00:20.00]final lyric"
        } else {
            panic!("chunked request did not contain a numbered window prompt")
        };
        write_openai_content_stream(stream, content);
    });
    let mut profile = ApiProviderProfile::new(ApiProviderPreset::CustomOpenAiChatAudio);
    profile.base_url = base_url;
    profile.selected_model_id = "chunked-audio-test".to_string();
    let mut item = SongQueueItem::new(
        audio_path,
        SongMetadata::unknown_for_path(std::path::Path::new("chunked.wav")),
    );
    item.generation_hints.timestamp_alignment_mode = TimestampAlignmentMode::Auto;
    let runner = BatchRunnerHandle::new();
    let (sender, receiver) = async_channel::unbounded();
    assert!(runner.start_generation(
        vec![item],
        profile,
        Some(test_key()),
        1,
        temporary.path().join("prepared"),
        sender,
    ));
    let events = collect_batch_events(&receiver);
    let finished_lyrics = events
        .iter()
        .find_map(|event| match event {
            BatchEvent::TranscriptionFinished { lyrics, .. } => Some(lyrics),
            _ => None,
        })
        .expect("chunked transcription finished");
    assert_eq!(
        finished_lyrics
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>(),
        vec![
            "chunk one unique",
            "chunk one unique",
            "shared boundary line",
            "middle lyric",
            "shared end boundary",
            "final lyric"
        ]
    );
    assert_eq!(
        finished_lyrics
            .lines
            .iter()
            .map(|line| line.start_milliseconds)
            .collect::<Vec<_>>(),
        vec![10_000, 12_000, 48_000, 56_000, 99_500, 116_000]
    );
    assert!(finished_lyrics
        .lines
        .windows(2)
        .all(|pair| pair[0].start_milliseconds < pair[1].start_milliseconds));
    assert!(finished_lyrics
        .lines
        .iter()
        .all(|line| line.start_milliseconds <= 130_000));
    let transcript_blocks = reconstructed_transcript_blocks(&events);
    assert_eq!(
        transcript_blocks,
        vec![
            (
                Some(0),
                GenerationTranscriptBlockKind::ProviderAnswer,
                false,
                "[00:10.00]chunk one unique\n[00:12.00]chunk one unique\n[00:48.00]shared boundary line"
                    .to_string()
            ),
            (
                Some(1),
                GenerationTranscriptBlockKind::ProviderAnswer,
                false,
                "[00:02.20]shared boundary line\n[00:10.00]middle lyric\n[00:53.50]shared end boundary"
                    .to_string()
            ),
            (
                Some(2),
                GenerationTranscriptBlockKind::ProviderAnswer,
                false,
                "[00:03.40]shared end boundary\n[00:20.00]final lyric".to_string()
            )
        ]
    );
    assert!(!transcript_blocks
        .iter()
        .any(|(_, _, _, text)| text.contains("[01:39.50]") || text.contains("[01:56.00]")));
    let partial_snapshots = events
        .iter()
        .filter_map(|event| match event {
            BatchEvent::PartialLyricsSnapshot { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(partial_snapshots.len(), 3);
    for snapshot in &partial_snapshots {
        let snapshot_lyrics =
            parse_lrc(snapshot).expect("completed chunk snapshot must be valid LRC");
        assert!(snapshot_lyrics
            .lines
            .windows(2)
            .all(|pair| pair[0].start_milliseconds < pair[1].start_milliseconds));
        assert!(!snapshot.contains("[00:53.50]shared end boundary"));
    }
    let final_snapshot = partial_snapshots.last().expect("final stitched snapshot");
    assert_eq!(final_snapshot.matches("shared end boundary").count(), 1);
    assert!(final_snapshot.contains("[01:39.50]shared end boundary"));
    assert!(events
        .iter()
        .all(|event| !matches!(event, BatchEvent::PartialLyricsDelta { .. })));
    assert_eq!(finished_lyrics.lines[0].end_milliseconds, Some(12_000));
    assert_eq!(finished_lyrics.lines[2].end_milliseconds, Some(56_000));
    assert_eq!(finished_lyrics.lines[4].end_milliseconds, Some(116_000));
    let chunk_progress = events
        .iter()
        .filter_map(|event| match event {
            BatchEvent::GenerationDiagnosticsUpdated { diagnostics, .. } => {
                Some((diagnostics.completed_chunks, diagnostics.total_chunks))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(chunk_progress.last(), Some(&(Some(3), Some(3))));
    assert!(events.iter().any(|event| matches!(
        event,
        BatchEvent::JobStatus {
            status: SongQueueStatus::ReadyForReview,
            ..
        }
    )));

    let recorded_requests = (0..3)
        .map(|_| requests.recv().expect("recorded chunk request"))
        .collect::<Vec<_>>();
    assert!(requests.try_recv().is_err());
    let prompts = recorded_requests
        .iter()
        .map(|request| openai_user_prompt_from_request(request))
        .collect::<Vec<_>>();
    for (index, prompt) in prompts.iter().enumerate() {
        assert!(prompt.contains(&format!("Window {}/3", index + 1)));
        assert!(prompt.contains("Emit timestamps relative to the start of THIS audio clip"));
        assert!(prompt.contains("AUDIO TIMING ANCHORS (REFERENCE ONLY)"));
    }
    let payload_durations = recorded_requests
        .iter()
        .map(|request| wav_duration_milliseconds(&openai_audio_bytes_from_request(request)))
        .collect::<Vec<_>>();
    assert!(!prompts[0].contains("PRIOR LYRIC WORDS — ALREADY TRANSCRIBED"));
    assert!(prompts[1].contains("PRIOR LYRIC WORDS — ALREADY TRANSCRIBED"));
    assert!(prompts[1].contains("chunk one unique"));
    assert!(prompts[2].contains("PRIOR LYRIC WORDS — ALREADY TRANSCRIBED"));
    assert!(prompts[2].contains("middle lyric"));
    for (index, prompt) in prompts.iter().enumerate() {
        let anchors_section = prompt
            .split("AUDIO TIMING ANCHORS (REFERENCE ONLY):")
            .nth(1)
            .and_then(|section| section.split("\n\n").next())
            .expect("localized anchors section");
        assert!(prompt_clock_positions(anchors_section)
            .iter()
            .all(|position| *position <= payload_durations[index]));
        if index > 0 {
            let prior_section = prompt
                .split("PRIOR LYRIC WORDS — ALREADY TRANSCRIBED (REFERENCE ONLY):")
                .nth(1)
                .expect("prior lyric words section");
            assert!(prompt_clock_positions(prior_section).is_empty());
        }
    }
    assert!((45_000..=65_000).contains(&payload_durations[0]));
    assert!((45_000..=65_000).contains(&payload_durations[1]));
    assert!((25_000..=45_000).contains(&payload_durations[2]));
    assert!(payload_durations.iter().all(|duration| *duration < 100_000));
    server.join().expect("chunked alignment server");
}

#[test]
fn chunked_generation_cancellation_stops_before_later_chunks() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let audio_path = write_deterministic_wav(
        temporary.path(),
        "chunked-cancel.wav",
        130_000,
        &[
            (0, 47_000, 880.0),
            (53_000, 95_000, 760.0),
            (105_000, 130_000, 660.0),
        ],
    );
    let (seen_sender, seen_receiver) = std::sync::mpsc::channel();
    let (base_url, requests, server) = start_streaming_mock_server(2, move |request, stream| {
        let prompt = openai_user_prompt_from_request(request);
        let chunk_index = if prompt.contains("Window 1/3") {
            1usize
        } else if prompt.contains("Window 2/3") {
            2usize
        } else {
            3usize
        };
        write_sse_headers(stream);
        if chunk_index == 1 {
            let _ = seen_sender.send(chunk_index);
            write_openai_sse_delta(stream, "[00:10.00]first chunk lyric");
            write_sse_payload(stream, "[DONE]");
        } else {
            write_openai_sse_delta(stream, "[00:01.00]unfinished clip lyric");
            let _ = seen_sender.send(chunk_index);
            std::thread::sleep(std::time::Duration::from_millis(1_500));
        }
    });
    let mut profile = ApiProviderProfile::new(ApiProviderPreset::CustomOpenAiChatAudio);
    profile.base_url = base_url;
    profile.selected_model_id = "chunked-cancel-test".to_string();
    let mut item = SongQueueItem::new(
        audio_path,
        SongMetadata::unknown_for_path(std::path::Path::new("chunked-cancel.wav")),
    );
    item.generation_hints.timestamp_alignment_mode = TimestampAlignmentMode::ChunkedWindows;
    let song_id = item.id;
    let runner = BatchRunnerHandle::new();
    let (sender, receiver) = async_channel::unbounded();
    assert!(runner.start_generation(
        vec![item],
        profile,
        Some(test_key()),
        1,
        temporary.path().join("prepared"),
        sender,
    ));
    assert_eq!(
        seen_receiver
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("first chunk request seen"),
        1
    );
    assert_eq!(
        seen_receiver
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("second chunk request seen"),
        2
    );
    let mut events = Vec::new();
    let mut second_clip_streaming_seen = false;
    let wait_deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while std::time::Instant::now() < wait_deadline && !second_clip_streaming_seen {
        while let Ok(event) = receiver.try_recv() {
            second_clip_streaming_seen = matches!(
                &event,
                BatchEvent::JobStatus {
                    status: SongQueueStatus::StreamingLyrics,
                    message,
                    ..
                } if message.contains("Chunk 2/3")
            );
            events.push(event);
            if second_clip_streaming_seen {
                break;
            }
        }
        if !second_clip_streaming_seen {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    assert!(second_clip_streaming_seen);
    runner.cancel_song(song_id);
    events.extend(collect_batch_events(&receiver));
    assert!(events.iter().any(|event| matches!(
        event,
        BatchEvent::JobStatus {
            status: SongQueueStatus::Cancelled,
            ..
        }
    )));
    assert!(!events
        .iter()
        .any(|event| matches!(event, BatchEvent::TranscriptionFinished { .. })));
    let transcript_blocks = reconstructed_transcript_blocks(&events);
    assert_eq!(
        transcript_blocks,
        vec![
            (
                Some(0),
                GenerationTranscriptBlockKind::ProviderAnswer,
                false,
                "[00:10.00]first chunk lyric".to_string()
            ),
            (
                Some(1),
                GenerationTranscriptBlockKind::ProviderAnswer,
                false,
                "[00:01.00]unfinished clip lyric".to_string()
            )
        ]
    );
    let unfinished_position = events
        .iter()
        .position(|event| matches!(
            event,
            BatchEvent::GenerationTranscriptChunk { chunk, .. } if chunk.contains("unfinished clip lyric")
        ))
        .expect("buffered unfinished chunk text event");
    let cancelled_position = events
        .iter()
        .position(|event| {
            matches!(
                event,
                BatchEvent::JobStatus {
                    status: SongQueueStatus::Cancelled,
                    ..
                }
            )
        })
        .expect("cancelled status event");
    assert!(unfinished_position < cancelled_position);
    assert!(!events.iter().any(|event| matches!(
        event,
        BatchEvent::GenerationTranscriptChunk {
            clip_index: Some(2),
            ..
        }
    )));
    assert!(events
        .iter()
        .all(|event| !matches!(event, BatchEvent::PartialLyricsDelta { .. })));
    let partial_snapshots = events
        .iter()
        .filter_map(|event| match event {
            BatchEvent::PartialLyricsSnapshot { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(partial_snapshots, vec!["[00:10.00]first chunk lyric\n"]);
    parse_lrc(partial_snapshots[0]).expect("salvageable completed clip snapshot");
    assert!(!partial_snapshots
        .iter()
        .any(|snapshot| snapshot.contains("unfinished clip lyric")));
    let mut request_count = 0usize;
    while requests.try_recv().is_ok() {
        request_count += 1;
    }
    assert_eq!(request_count, 2);
    server.join().expect("chunked cancellation server");
}

#[test]
fn chunked_generation_failure_flushes_buffered_clip_text_and_preserves_completed_snapshot() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let audio_path = write_deterministic_wav(
        temporary.path(),
        "chunked-failure.wav",
        130_000,
        &[
            (0, 47_000, 880.0),
            (53_000, 95_000, 760.0),
            (105_000, 130_000, 660.0),
        ],
    );
    let (base_url, requests, server) = start_streaming_mock_server(2, move |request, stream| {
        let prompt = openai_user_prompt_from_request(request);
        write_sse_headers(stream);
        if prompt.contains("Window 1/3") {
            write_openai_sse_delta(stream, "[00:10.00]first chunk lyric");
            write_sse_payload(stream, "[DONE]");
        } else {
            write_openai_sse_delta(stream, "[00:01.00]partially streamed failure lyric");
            write_sse_payload(
                stream,
                &json!({
                    "error": { "message": "provider exploded mid-stream" }
                })
                .to_string(),
            );
        }
    });
    let mut profile = ApiProviderProfile::new(ApiProviderPreset::CustomOpenAiChatAudio);
    profile.base_url = base_url;
    profile.selected_model_id = "chunked-failure-test".to_string();
    let mut item = SongQueueItem::new(
        audio_path,
        SongMetadata::unknown_for_path(std::path::Path::new("chunked-failure.wav")),
    );
    item.generation_hints.timestamp_alignment_mode = TimestampAlignmentMode::ChunkedWindows;
    let runner = BatchRunnerHandle::new();
    let (sender, receiver) = async_channel::unbounded();
    assert!(runner.start_generation(
        vec![item],
        profile,
        Some(test_key()),
        1,
        temporary.path().join("prepared"),
        sender,
    ));
    let events = collect_batch_events(&receiver);
    let transcript_blocks = reconstructed_transcript_blocks(&events);
    assert_eq!(
        transcript_blocks,
        vec![
            (
                Some(0),
                GenerationTranscriptBlockKind::ProviderAnswer,
                false,
                "[00:10.00]first chunk lyric".to_string()
            ),
            (
                Some(1),
                GenerationTranscriptBlockKind::ProviderAnswer,
                false,
                "[00:01.00]partially streamed failure lyric".to_string()
            )
        ]
    );
    let partial_position = events
        .iter()
        .position(|event| matches!(
            event,
            BatchEvent::GenerationTranscriptChunk { chunk, .. } if chunk.contains("partially streamed failure lyric")
        ))
        .expect("buffered failure chunk text event");
    let failed_position = events
        .iter()
        .position(|event| {
            matches!(
                event,
                BatchEvent::JobStatus {
                    status: SongQueueStatus::Failed(_),
                    ..
                }
            )
        })
        .expect("failed status event");
    assert!(partial_position < failed_position);
    let failure_message = events
        .iter()
        .find_map(|event| match event {
            BatchEvent::JobStatus {
                status: SongQueueStatus::Failed(message),
                ..
            } => Some(message.as_str()),
            _ => None,
        })
        .expect("failure message");
    assert!(failure_message.contains("provider exploded mid-stream"));
    let partial_snapshots = events
        .iter()
        .filter_map(|event| match event {
            BatchEvent::PartialLyricsSnapshot { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(partial_snapshots, vec!["[00:10.00]first chunk lyric\n"]);
    assert!(!events
        .iter()
        .any(|event| matches!(event, BatchEvent::TranscriptionFinished { .. })));
    let mut request_count = 0usize;
    while requests.try_recv().is_ok() {
        request_count += 1;
    }
    assert_eq!(request_count, 2);
    server.join().expect("chunked failure server");
}

#[test]
fn chunked_generation_tolerates_empty_instrumental_chunks() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let audio_path = write_deterministic_wav(
        temporary.path(),
        "instrumental-chunk.wav",
        65_000,
        &[(0, 47_000, 880.0), (53_000, 65_000, 660.0)],
    );
    let (base_url, _requests, server) = start_streaming_mock_server(2, move |request, stream| {
        let prompt = openai_user_prompt_from_request(request);
        write_sse_headers(stream);
        if prompt.contains("Window 1/2") {
            write_openai_sse_delta(stream, "[00:10.00]only vocal lyric");
        }
        write_sse_payload(stream, "[DONE]");
    });
    let mut profile = ApiProviderProfile::new(ApiProviderPreset::CustomOpenAiChatAudio);
    profile.base_url = base_url;
    profile.selected_model_id = "instrumental-chunk-test".to_string();
    let mut item = SongQueueItem::new(
        audio_path,
        SongMetadata::unknown_for_path(std::path::Path::new("instrumental-chunk.wav")),
    );
    item.generation_hints.timestamp_alignment_mode = TimestampAlignmentMode::ChunkedWindows;
    let runner = BatchRunnerHandle::new();
    let (sender, receiver) = async_channel::unbounded();
    assert!(runner.start_generation(
        vec![item],
        profile,
        Some(test_key()),
        1,
        temporary.path().join("prepared"),
        sender,
    ));
    let events = collect_batch_events(&receiver);
    let finished_lyrics = events
        .iter()
        .find_map(|event| match event {
            BatchEvent::TranscriptionFinished { lyrics, .. } => Some(lyrics),
            _ => None,
        })
        .expect("instrumental chunk transcription finished");
    assert_eq!(finished_lyrics.lines.len(), 1);
    assert_eq!(finished_lyrics.lines[0].text, "only vocal lyric");
    assert_eq!(finished_lyrics.lines[0].start_milliseconds, 10_000);
    server.join().expect("instrumental chunk server");
}

#[test]
fn chunked_generation_preserves_non_lrc_clip_text_without_stitching_it() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let audio_path = write_deterministic_wav(
        temporary.path(),
        "non-lrc-chunk.wav",
        65_000,
        &[(0, 47_000, 880.0), (53_000, 65_000, 660.0)],
    );
    let (base_url, _requests, server) = start_streaming_mock_server(2, move |request, stream| {
        let prompt = openai_user_prompt_from_request(request);
        write_sse_headers(stream);
        if prompt.contains("Window 1/2") {
            write_openai_sse_delta(stream, "[00:10.00]vocal lyric");
        } else {
            write_openai_sse_delta(stream, "Instrumental passage with no sung words.");
        }
        write_sse_payload(stream, "[DONE]");
    });
    let mut profile = ApiProviderProfile::new(ApiProviderPreset::CustomOpenAiChatAudio);
    profile.base_url = base_url;
    profile.selected_model_id = "non-lrc-chunk-test".to_string();
    let mut item = SongQueueItem::new(
        audio_path,
        SongMetadata::unknown_for_path(std::path::Path::new("non-lrc-chunk.wav")),
    );
    item.generation_hints.timestamp_alignment_mode = TimestampAlignmentMode::ChunkedWindows;
    let runner = BatchRunnerHandle::new();
    let (sender, receiver) = async_channel::unbounded();
    assert!(runner.start_generation(
        vec![item],
        profile,
        Some(test_key()),
        1,
        temporary.path().join("prepared"),
        sender,
    ));
    let events = collect_batch_events(&receiver);
    let transcript_blocks = reconstructed_transcript_blocks(&events);
    assert_eq!(
        transcript_blocks,
        vec![
            (
                Some(0),
                GenerationTranscriptBlockKind::ProviderAnswer,
                false,
                "[00:10.00]vocal lyric".to_string()
            ),
            (
                Some(1),
                GenerationTranscriptBlockKind::ProviderAnswer,
                false,
                "Instrumental passage with no sung words.".to_string()
            )
        ]
    );
    let partial_snapshots = events
        .iter()
        .filter_map(|event| match event {
            BatchEvent::PartialLyricsSnapshot { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(partial_snapshots.len(), 1);
    assert!(!partial_snapshots[0].contains("Instrumental passage"));
    parse_lrc(partial_snapshots[0]).expect("snapshot remains valid LRC");
    let finished_lyrics = events
        .iter()
        .find_map(|event| match event {
            BatchEvent::TranscriptionFinished { lyrics, .. } => Some(lyrics),
            _ => None,
        })
        .expect("non-LRC chunk transcription finished");
    assert_eq!(finished_lyrics.lines.len(), 1);
    assert_eq!(finished_lyrics.lines[0].text, "vocal lyric");
    server.join().expect("non-LRC chunk server");
}

#[test]
fn single_pass_alignment_sends_one_full_length_request_for_long_audio() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let audio_path = write_deterministic_wav(
        temporary.path(),
        "single-pass.wav",
        130_000,
        &[(0, 130_000, 880.0)],
    );
    let (base_url, requests, server) = start_streaming_mock_server(1, move |_, stream| {
        write_openai_content_stream(stream, "[00:01.00]single pass lyric");
    });
    let mut profile = ApiProviderProfile::new(ApiProviderPreset::CustomOpenAiChatAudio);
    profile.base_url = base_url;
    profile.selected_model_id = "single-pass-test".to_string();
    let mut item = SongQueueItem::new(
        audio_path,
        SongMetadata::unknown_for_path(std::path::Path::new("single-pass.wav")),
    );
    item.generation_hints.timestamp_alignment_mode = TimestampAlignmentMode::SinglePass;
    let runner = BatchRunnerHandle::new();
    let (sender, receiver) = async_channel::unbounded();
    assert!(runner.start_generation(
        vec![item],
        profile,
        Some(test_key()),
        1,
        temporary.path().join("prepared"),
        sender,
    ));
    let events = collect_batch_events(&receiver);
    assert!(events
        .iter()
        .any(|event| matches!(event, BatchEvent::TranscriptionFinished { .. })));
    let request = requests.recv().expect("single pass request");
    assert!(requests.try_recv().is_err());
    let prompt = openai_user_prompt_from_request(&request);
    assert!(!prompt.contains("Window 1/"));
    let audio_bytes = openai_audio_bytes_from_request(&request);
    assert!(wav_duration_milliseconds(&audio_bytes).abs_diff(130_000) <= 100);
    server.join().expect("single pass server");
}

#[test]
fn timestamp_shift_transforms_support_from_index_offsets_and_monotonic_validation() {
    let lyrics = parse_lrc("[00:10.00]before\n[00:20.00]middle\n[00:30.00]after")
        .expect("parse timestamp shift fixture");
    let shifted_forward = shift_timestamps_from_index(&lyrics, 1, 1_500);
    assert_eq!(shifted_forward.lines[0].start_milliseconds, 10_000);
    assert_eq!(shifted_forward.lines[1].start_milliseconds, 21_500);
    assert_eq!(shifted_forward.lines[2].start_milliseconds, 31_500);
    assert_eq!(shifted_forward.lines[0].end_milliseconds, Some(21_500));
    assert_eq!(shifted_forward.lines[1].end_milliseconds, Some(31_500));

    let shifted_backward = shift_timestamps_from_index(&lyrics, 1, -5_000);
    assert_eq!(shifted_backward.lines[0].start_milliseconds, 10_000);
    assert_eq!(shifted_backward.lines[1].start_milliseconds, 15_000);
    assert_eq!(shifted_backward.lines[2].start_milliseconds, 25_000);

    let clamped_backward = shift_timestamps_from_index(&lyrics, 1, -30_000);
    assert_eq!(clamped_backward.lines[0].start_milliseconds, 10_000);
    assert!(clamped_backward.lines[1].start_milliseconds > 10_000);
    assert!(clamped_backward
        .lines
        .windows(2)
        .all(|pair| pair[0].start_milliseconds < pair[1].start_milliseconds));

    let zero_clamped = shift_all_timestamps(&lyrics, -30_000);
    assert_eq!(zero_clamped.lines[0].start_milliseconds, 0);
    assert!(zero_clamped.lines.iter().all(|line| line
        .end_milliseconds
        .is_none_or(|end| end >= line.start_milliseconds)));
    for shifted in [
        shifted_forward,
        shifted_backward,
        clamped_backward,
        zero_clamped,
    ] {
        assert!(!validate_synced_lyrics(&shifted, Some(60_000))
            .iter()
            .any(|issue| issue.severity == LyricValidationSeverity::Error
                && issue.code == "non-monotonic-timestamp"));
    }

    let adjacent_lines =
        parse_lrc("[00:01.00]first\n[00:01.20]second").expect("parse adjacent onset fixture");
    let unsnapped_at_next_line = snap_timestamps_to_onsets(&adjacent_lines, &[1_200], 350);
    assert_eq!(unsnapped_at_next_line.lines[0].start_milliseconds, 1_000);
    assert_eq!(unsnapped_at_next_line.lines[1].start_milliseconds, 1_200);
}

#[test]
fn settings_font_scale_migrates_and_normalizes_schema_v4() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let root = temporary.path().join("storage");
    let paths = AppPaths {
        storage_mode: StorageMode::Portable,
        config_dir: root.clone(),
        state_dir: root.clone(),
        data_dir: root.clone(),
        cache_dir: root.join("cache"),
        logs_dir: root.join("logs"),
        temp_audio_dir: root.join("cache").join("prepared-audio"),
        updates_dir: root.join("cache").join("updates"),
    };
    paths
        .ensure_directories()
        .expect("create settings directories");
    for (legacy_scale, expected_percent) in [("Compact", 90), ("Default", 100), ("Large", 115)] {
        let legacy = json!({
            "schema_version": 3,
            "ui": {
                "font_scale": legacy_scale
            }
        });
        std::fs::write(
            paths.settings_file(),
            serde_json::to_vec_pretty(&legacy).expect("serialize schema v3 settings"),
        )
        .expect("write schema v3 settings");
        let loaded = load_settings(&paths);
        assert!(loaded.warning.is_none());
        assert_eq!(loaded.settings.schema_version, 4);
        assert_eq!(loaded.settings.ui.font_scale_percent, expected_percent);
    }
    for (stored_percent, expected_percent) in [(42, 75), (113, 115), (260, 200)] {
        let current = json!({
            "schema_version": 4,
            "ui": {
                "font_scale_percent": stored_percent
            }
        });
        std::fs::write(
            paths.settings_file(),
            serde_json::to_vec_pretty(&current).expect("serialize schema v4 settings"),
        )
        .expect("write schema v4 settings");
        let loaded = load_settings(&paths);
        assert!(loaded.warning.is_none());
        assert_eq!(loaded.settings.schema_version, 4);
        assert_eq!(loaded.settings.ui.font_scale_percent, expected_percent);
    }
}

fn multipart_form_field(request: &[u8], field_name: &str) -> Option<String> {
    let request_text = String::from_utf8_lossy(request);
    let marker = format!("name=\"{field_name}\"");
    let field_start = request_text.find(&marker)? + marker.len();
    let after_marker = &request_text[field_start..];
    let value_start = after_marker.find("\r\n\r\n")? + 4;
    let value_and_rest = &after_marker[value_start..];
    let value_end = value_and_rest.find("\r\n")?;
    Some(value_and_rest[..value_end].to_string())
}

fn openai_user_prompt_from_request(request: &[u8]) -> String {
    request_body_json(request)
        .pointer("/messages/1/content/0/text")
        .and_then(|value| value.as_str())
        .expect("OpenAI user prompt")
        .to_string()
}

fn openai_audio_bytes_from_request(request: &[u8]) -> Vec<u8> {
    let body = request_body_json(request);
    let encoded = body
        .pointer("/messages/1/content/1/input_audio/data")
        .and_then(|value| value.as_str())
        .expect("OpenAI input audio data");
    base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .expect("decode OpenAI input audio")
}

fn write_openai_content_stream(stream: &mut TcpStream, content: &str) {
    write_sse_headers(stream);
    write_openai_sse_delta(stream, content);
    write_sse_payload(stream, "[DONE]");
}

fn test_lyric_line(start_milliseconds: u64, text: &str) -> SyncedLyricLine {
    SyncedLyricLine {
        id: Uuid::new_v4(),
        start_milliseconds,
        end_milliseconds: None,
        text: text.to_string(),
    }
}

fn write_deterministic_wav(
    directory: &std::path::Path,
    file_name: &str,
    duration_milliseconds: u64,
    tone_segments: &[(u64, u64, f32)],
) -> std::path::PathBuf {
    let sample_rate_hz = 16_000_u64;
    let sample_count = (duration_milliseconds * sample_rate_hz / 1_000) as usize;
    let mut samples = vec![0.0_f32; sample_count];
    for (start_milliseconds, end_milliseconds, frequency_hz) in tone_segments {
        let start_sample = (*start_milliseconds * sample_rate_hz / 1_000) as usize;
        let end_sample =
            (*end_milliseconds * sample_rate_hz / 1_000).min(sample_count as u64) as usize;
        for (index, sample) in samples[start_sample..end_sample].iter_mut().enumerate() {
            let time_seconds = index as f32 / sample_rate_hz as f32;
            let modulation_envelope =
                0.5 + 0.5 * (time_seconds * 2.0 * std::f32::consts::TAU).cos();
            *sample = (time_seconds * frequency_hz * std::f32::consts::TAU).sin()
                * 0.5
                * modulation_envelope;
        }
    }
    let bytes = encode_mono_samples_as_wav_bytes(&samples, sample_rate_hz as u32)
        .expect("encode deterministic wav");
    let path = directory.join(file_name);
    std::fs::write(&path, bytes).expect("write deterministic wav");
    path
}

fn wav_duration_milliseconds(bytes: &[u8]) -> u64 {
    let sample_rate = wav_sample_rate(bytes) as u64;
    let sample_count = wav_data_bytes(bytes).len() as u64 / 2;
    sample_count * 1_000 / sample_rate
}

fn collect_batch_events(receiver: &async_channel::Receiver<BatchEvent>) -> Vec<BatchEvent> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let mut events = Vec::new();
    while std::time::Instant::now() < deadline {
        match receiver.try_recv() {
            Ok(event) => {
                let finished = matches!(event, BatchEvent::BatchFinished { .. });
                events.push(event);
                if finished {
                    break;
                }
            }
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(10)),
        }
    }
    events
}

fn prompt_clock_positions(text: &str) -> Vec<u64> {
    text.match_indices('[')
        .flat_map(|(start, _)| {
            let Some(end) = text[start..].find(']').map(|end| end + start) else {
                return Vec::new();
            };
            text[start + 1..end]
                .split('–')
                .filter_map(|clock| {
                    let (minutes, seconds) = clock.split_once(':')?;
                    let minutes = minutes.parse::<u64>().ok()?;
                    let (whole_seconds, centiseconds) = seconds.split_once('.')?;
                    Some(
                        minutes * 60_000
                            + whole_seconds.parse::<u64>().ok()? * 1_000
                            + centiseconds.parse::<u64>().ok()? * 10,
                    )
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

fn reconstructed_transcript_blocks(
    events: &[BatchEvent],
) -> Vec<(Option<usize>, GenerationTranscriptBlockKind, bool, String)> {
    let mut blocks: Vec<(Option<usize>, GenerationTranscriptBlockKind, bool, String)> = Vec::new();
    for event in events {
        let BatchEvent::GenerationTranscriptChunk {
            clip_index,
            kind,
            reasoning_summary,
            chunk,
            ..
        } = event
        else {
            continue;
        };
        if let Some((last_clip_index, last_kind, last_reasoning_summary, text)) = blocks.last_mut()
        {
            if *last_clip_index == *clip_index
                && *last_kind == *kind
                && *last_reasoning_summary == *reasoning_summary
            {
                text.push_str(chunk);
                continue;
            }
        }
        blocks.push((*clip_index, *kind, *reasoning_summary, chunk.clone()));
    }
    blocks
}

fn wav_sample_rate(bytes: &[u8]) -> u32 {
    assert!(bytes.starts_with(b"RIFF"));
    u32::from_le_bytes([bytes[24], bytes[25], bytes[26], bytes[27]])
}

fn wav_data_bytes(bytes: &[u8]) -> &[u8] {
    assert!(bytes.starts_with(b"RIFF"));
    assert_eq!(&bytes[8..12], b"WAVE");
    let mut offset = 12usize;
    while offset + 8 <= bytes.len() {
        let chunk_size = u32::from_le_bytes([
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ]) as usize;
        let data_start = offset + 8;
        let data_end = data_start + chunk_size;
        if &bytes[offset..offset + 4] == b"data" {
            return &bytes[data_start..data_end];
        }
        offset = data_end + (chunk_size % 2);
    }
    panic!("wav data chunk missing");
}

fn write_test_audio(directory: &std::path::Path) -> std::path::PathBuf {
    let path = directory.join("test-song.wav");
    std::fs::write(&path, prepared_test_tone().bytes.clone()).expect("write test audio");
    path
}

fn test_key() -> ResolvedApiKey {
    ResolvedApiKey {
        secret: "test-key".to_string(),
        source: ApiKeySource::SessionMemory,
    }
}

struct MockResponse {
    status: u16,
    body: String,
    headers: Vec<(String, String)>,
}

fn json_response(value: serde_json::Value) -> MockResponse {
    MockResponse {
        status: 200,
        body: value.to_string(),
        headers: Vec::new(),
    }
}

fn start_mock_server(
    request_count: usize,
    responder: impl Fn(&[u8]) -> MockResponse + Send + Sync + 'static,
) -> (String, Receiver<Vec<u8>>, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock server");
    let address = listener.local_addr().expect("mock server address");
    let (sender, receiver) = std::sync::mpsc::channel();
    let server = std::thread::spawn(move || {
        let responder = std::sync::Arc::new(responder);
        for _ in 0..request_count {
            let (mut stream, _) = listener.accept().expect("accept mock request");
            let sender = sender.clone();
            let responder = responder.clone();
            std::thread::spawn(move || {
                let request = read_http_request(&mut stream);
                let _ = sender.send(request.clone());
                let response_parts = responder(&request);
                let status = response_parts.status;
                let body = response_parts.body;
                let status_text = if status == 200 { "OK" } else { "ERROR" };
                let extra_headers = response_parts
                    .headers
                    .iter()
                    .map(|(name, value)| format!("{name}: {value}\r\n"))
                    .collect::<String>();
                let response = format!(
                    "HTTP/1.1 {status} {status_text}\r\ncontent-type: application/json\r\n{}content-length: {}\r\nconnection: close\r\n\r\n{}",
                    extra_headers,
                    body.len(),
                    body
                );
                stream
                    .write_all(response.as_bytes())
                    .expect("write mock response");
            });
        }
    });
    (format!("http://{address}"), receiver, server)
}

fn read_http_request(stream: &mut TcpStream) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut buffer = [0_u8; 8192];
    let mut header_end = None;
    let mut content_length = 0usize;
    loop {
        let count = stream.read(&mut buffer).expect("read mock request");
        if count == 0 {
            break;
        }
        bytes.extend_from_slice(&buffer[..count]);
        if header_end.is_none() {
            if let Some(position) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
                header_end = Some(position + 4);
                let headers = String::from_utf8_lossy(&bytes[..position]);
                content_length = headers
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().ok())?
                    })
                    .unwrap_or(0);
            }
        }
        if header_end.is_some_and(|end| bytes.len() >= end + content_length) {
            break;
        }
    }
    bytes
}

fn start_streaming_mock_server(
    request_count: usize,
    responder: impl Fn(&[u8], &mut TcpStream) + Send + Sync + 'static,
) -> (String, Receiver<Vec<u8>>, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind streaming mock server");
    let address = listener
        .local_addr()
        .expect("streaming mock server address");
    let (sender, receiver) = std::sync::mpsc::channel();
    let server = std::thread::spawn(move || {
        let responder = std::sync::Arc::new(responder);
        for _ in 0..request_count {
            let (mut stream, _) = listener.accept().expect("accept streaming mock request");
            let sender = sender.clone();
            let responder = responder.clone();
            std::thread::spawn(move || {
                let request = read_http_request(&mut stream);
                let _ = sender.send(request.clone());
                responder(&request, &mut stream);
            });
        }
    });
    (format!("http://{address}"), receiver, server)
}

fn write_sse_headers(stream: &mut TcpStream) {
    stream
        .write_all(
            b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncache-control: no-cache\r\nconnection: close\r\n\r\n",
        )
        .expect("write SSE headers");
    stream.flush().expect("flush SSE headers");
}

fn write_sse_payload(stream: &mut TcpStream, payload: &str) -> bool {
    stream
        .write_all(format!("data: {payload}\n\n").as_bytes())
        .and_then(|_| stream.flush())
        .is_ok()
}

fn write_sse_comment(stream: &mut TcpStream, comment: &str) -> bool {
    stream
        .write_all(format!(": {comment}\n\n").as_bytes())
        .and_then(|_| stream.flush())
        .is_ok()
}

fn write_sse_multiline_payload(stream: &mut TcpStream, first: &str, second: &str) -> bool {
    stream
        .write_all(format!("data: {first}\ndata: {second}\n\n").as_bytes())
        .and_then(|_| stream.flush())
        .is_ok()
}

fn write_openai_sse_delta(stream: &mut TcpStream, text: &str) -> bool {
    let payload = json!({
        "choices": [{
            "delta": { "content": text }
        }]
    })
    .to_string();
    write_sse_payload(stream, &payload)
}

fn write_gemini_sse_delta(stream: &mut TcpStream, text: &str) -> bool {
    let payload = json!({
        "candidates": [{
            "content": { "parts": [{ "text": text }] }
        }]
    })
    .to_string();
    write_sse_payload(stream, &payload)
}

fn request_body_json(request: &[u8]) -> serde_json::Value {
    let separator = request
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("request header separator")
        + 4;
    serde_json::from_slice(&request[separator..]).expect("request JSON body")
}
