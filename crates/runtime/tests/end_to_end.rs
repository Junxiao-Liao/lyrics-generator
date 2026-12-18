use base64::Engine;
use lyrics_audio::audio_preparation::{
    prepare_audio_for_upload, prepared_test_tone, DEFAULT_INLINE_LIMIT_BYTES,
};
use lyrics_audio::lyric_embedding::embed_synced_lyrics;
use lyrics_core::api_provider::{ApiProviderPreset, ApiProviderProfile};
use lyrics_core::output_file_naming::{
    output_file_name_pattern_is_valid, render_output_file_name, DEFAULT_OUTPUT_FILE_NAME_PATTERN,
};
use lyrics_core::song_metadata::SongMetadata;
use lyrics_core::song_queue::{EmbeddingPreferences, SongQueueItem, SongQueueStatus};
use lyrics_core::synced_lyrics::{
    format_lrc, format_lrc_timestamp, format_plain_text, parse_lrc, SyncedLyricLine, SyncedLyrics,
};
use lyrics_runtime::api_keys::{ApiKeySource, ResolvedApiKey};
use lyrics_runtime::audio_api::{refine_audio_lyrics, transcribe_audio};
use lyrics_runtime::batch::BatchRunnerHandle;
use lyrics_runtime::model_catalog::discover_audio_models;
use lyrics_runtime::updater::{
    check_for_updates_with_loopback_urls_for_testing,
    download_and_verify_update_with_loopback_urls_for_testing, verify_download_integrity,
    UpdateDistribution,
};
use lyrics_storage::app_paths::{AppPaths, StorageMode};
use lyrics_storage::app_settings::{load_settings, save_settings, AppSettings};
use lyrics_storage::application_log::{append_application_log, redact_application_log_message};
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
    let lyrics =
        transcribe_audio(&profile, Some(&key), &prepared, None).expect("chat transcription");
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
        "code-switching",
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
    let embedded = embed_synced_lyrics(
        &audio_path,
        &SongMetadata::unknown_for_path(&audio_path),
        &lyrics,
        &EmbeddingPreferences::default(),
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
    let lyrics =
        transcribe_audio(&profile, Some(&key), &prepared, None).expect("Gemini transcription");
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
    let lyrics =
        transcribe_audio(&profile, Some(&key), &prepared, None).expect("transcription API result");
    assert_eq!(lyrics.lines.len(), 2);
    assert_eq!(lyrics.detected_language.as_deref(), Some("english"));
    assert_eq!(lyrics.lines[1].start_milliseconds, 1250);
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
    let lyrics =
        transcribe_audio(&profile, Some(&key), &prepared, None).expect("json fallback result");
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
    let (base_url, requests, server) = start_mock_server(1, move |_| {
        json_response(json!({
            "choices": [{
                "message": {
                    "content": "[00:00.80]corrected lyric"
                }
            }]
        }))
    });
    let mut profile = ApiProviderProfile::new(ApiProviderPreset::CustomOpenAiChatAudio);
    profile.base_url = base_url;
    profile.selected_model_id = "audio-chat-test".to_string();
    let key = test_key();
    let history = vec![lyrics_core::refinement::LyricRefinementTurn {
        role: lyrics_core::refinement::RefinementRole::User,
        message: "previous correction".to_string(),
    }];
    let refined = refine_audio_lyrics(
        &profile,
        Some(&key),
        &prepared,
        &current,
        "move the line slightly earlier",
        &history,
        None,
    )
    .expect("refinement");
    assert_eq!(refined.lines[0].text, "corrected lyric");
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
fn oversized_supported_audio_is_transcoded_before_upload() {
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
        if first_line.starts_with("POST /models/gemini-audio-test:generateContent") {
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
    let lyrics = transcribe_audio(&profile, Some(&key), &prepared, None)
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
    let preferences = EmbeddingPreferences::default();
    let result = embed_synced_lyrics(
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
        let preferences = EmbeddingPreferences {
            output_mode: lyrics_core::song_queue::EmbeddingOutputMode::WriteCopyToDirectory,
            output_directory: Some(output_directory.clone()),
            output_file_name_pattern: DEFAULT_OUTPUT_FILE_NAME_PATTERN.to_string(),
            create_backup_before_in_place_edit: false,
            also_write_lrc_sidecar: true,
        };
        let result = embed_synced_lyrics(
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
        assert!(result.embedded_path.exists());
        assert_ne!(result.embedded_path, source_path);
        assert_decodable_audio(&result.embedded_path, extension);
        let inspection = lyrics_audio::audio_inspection::inspect_audio(&result.embedded_path)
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
        let plain_tag = read_plain_lyrics_tag(&result.embedded_path)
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
    let preferences = EmbeddingPreferences {
        output_mode: lyrics_core::song_queue::EmbeddingOutputMode::WriteCopyToDirectory,
        output_directory: Some(temporary.path().join("named-output")),
        output_file_name_pattern: "{artist} - {title}".to_string(),
        create_backup_before_in_place_edit: false,
        also_write_lrc_sidecar: false,
    };
    assert!(output_file_name_pattern_is_valid(
        &preferences.output_file_name_pattern
    ));
    let legacy_preferences: EmbeddingPreferences =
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
    let result = embed_synced_lyrics(&source_path, &metadata, &lyrics, &preferences)
        .expect("embed with naming pattern");
    assert_eq!(
        result
            .embedded_path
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
    let preferences = EmbeddingPreferences {
        output_mode: lyrics_core::song_queue::EmbeddingOutputMode::WriteCopyToDirectory,
        output_directory: Some(output_dir),
        output_file_name_pattern: DEFAULT_OUTPUT_FILE_NAME_PATTERN.to_string(),
        create_backup_before_in_place_edit: false,
        also_write_lrc_sidecar: false,
    };
    let first_result = embed_synced_lyrics(
        &first,
        &SongMetadata::unknown_for_path(&first),
        &lyrics,
        &preferences,
    )
    .expect("first embed");
    let second_result = embed_synced_lyrics(
        &second,
        &SongMetadata::unknown_for_path(&second),
        &lyrics,
        &preferences,
    )
    .expect("second embed");
    assert_ne!(first_result.embedded_path, second_result.embedded_path);
    assert!(first_result.embedded_path.exists());
    assert!(second_result.embedded_path.exists());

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

fn request_body_json(request: &[u8]) -> serde_json::Value {
    let separator = request
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("request header separator")
        + 4;
    serde_json::from_slice(&request[separator..]).expect("request JSON body")
}
