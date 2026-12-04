use lyrics_audio::audio_file::{write_wav, AudioBuffer};
use lyrics_core::lyrics::ValidationSeverity;
use lyrics_core::model::CloudApiModelConfig;
use lyrics_core::pipeline::{GenerationPreferences, RhythmDensity};
use lyrics_runtime::orchestrator::{run_offline_pipeline, PipelineOutput};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::mpsc::Receiver;
use std::thread::JoinHandle;
use std::time::Duration;

#[test]
fn offline_pipeline_produces_aligned_lyrics_and_mixed_song() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let input_path = temporary.path().join("instrumental.wav");
    let output_directory = temporary.path().join("output");
    let duration_seconds = 12.0;
    write_instrumental(&input_path, duration_seconds);
    let preferences = GenerationPreferences {
        density: RhythmDensity::Balanced,
        ..GenerationPreferences::default()
    };
    let output = run_offline_pipeline(&input_path, &output_directory, &preferences)
        .expect("offline pipeline completes");
    assert_pipeline_output(&output, duration_seconds);
}

#[test]
fn cloud_api_pipeline_uses_openai_compatible_lyric_model() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let input_path = temporary.path().join("instrumental.wav");
    let output_directory = temporary.path().join("output");
    let duration_seconds = 12.0;
    write_instrumental(&input_path, duration_seconds);
    let (base_url, requests, server) = start_cloud_api_server();
    let preferences = GenerationPreferences {
        cloud_lyric_model: Some(CloudApiModelConfig {
            enabled: true,
            base_url,
            model: "cloud-test-model".to_string(),
            api_key: Some("cloud-test-key".to_string()),
            timeout_seconds: 10,
            max_output_tokens: Some(512),
            temperature: Some(0.7),
        }),
        ..GenerationPreferences::default()
    };
    let output = run_offline_pipeline(&input_path, &output_directory, &preferences)
        .expect("cloud API pipeline completes");
    assert_pipeline_output(&output, duration_seconds);
    assert!(output
        .generated
        .lyrics
        .lines
        .iter()
        .any(|line| line.text.starts_with("cloud lyric ")));
    let request = requests
        .recv_timeout(Duration::from_secs(2))
        .expect("cloud API request");
    assert!(request
        .to_ascii_lowercase()
        .contains("authorization: bearer cloud-test-key"));
    server.join().expect("cloud API server completes");
}

fn write_instrumental(path: &Path, duration_seconds: f64) {
    let sample_rate = 22_050;
    let frame_count = (sample_rate as f64 * duration_seconds) as usize;
    let samples = (0..frame_count)
        .map(|frame| {
            let time = frame as f32 / sample_rate as f32;
            let chord_position = (time / 3.0).floor() as usize % 4;
            let chord_roots = [220.0, 174.61, 261.63, 196.0];
            let root = chord_roots[chord_position];
            let harmony = [1.0, 1.25, 1.5]
                .iter()
                .map(|ratio| (2.0 * std::f32::consts::PI * root * ratio * time).sin() * 0.08)
                .sum::<f32>();
            let beat_phase = (time * 2.0) % 1.0;
            let percussion = if beat_phase < 0.035 {
                (2.0 * std::f32::consts::PI * 90.0 * time).sin() * 0.24 * (1.0 - beat_phase / 0.035)
            } else {
                0.0
            };
            (harmony + percussion) * 0.7
        })
        .collect::<Vec<_>>();
    let input = AudioBuffer {
        sample_rate,
        channels: 2,
        planar_samples: vec![samples.clone(), samples],
    };
    write_wav(path, &input).expect("write input wav");
}

fn assert_pipeline_output(output: &PipelineOutput, duration_seconds: f64) {
    assert!(!output.generated.lyrics.lines.is_empty());
    assert!(!output.generated.singing_metadata.is_empty());
    assert!(output
        .generated
        .validation_issues
        .iter()
        .all(|issue| issue.severity != ValidationSeverity::Error));
    assert!((output.mixed_duration_seconds - duration_seconds).abs() < 0.15);
    for path in [
        &output.artifacts.analysis_json,
        &output.artifacts.lyrics_json,
        &output.artifacts.standard_lrc,
        &output.artifacts.enhanced_lrc,
        &output.artifacts.singing_metadata_json,
        &output.artifacts.vocal_wav,
        &output.artifacts.mixed_wav,
    ] {
        assert!(path.exists(), "missing artifact {}", path.display());
        assert!(std::fs::metadata(path).expect("artifact metadata").len() > 0);
    }
    let standard_lrc = std::fs::read_to_string(&output.artifacts.standard_lrc).expect("read lrc");
    assert!(standard_lrc.contains('['));
    assert!(standard_lrc.lines().count() >= output.generated.lyrics.lines.len().min(1));
}

fn start_cloud_api_server() -> (String, Receiver<String>, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind cloud API server");
    let address = listener.local_addr().expect("cloud API server address");
    let (sender, receiver) = std::sync::mpsc::channel();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept cloud API request");
        let request = read_http_request(&mut stream);
        let _ = sender.send(String::from_utf8_lossy(&request).to_string());
        let body = cloud_response_body(&request);
        let response = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        stream
            .write_all(response.as_bytes())
            .expect("write cloud API response");
    });
    (format!("http://{}", address), receiver, server)
}

fn read_http_request(stream: &mut TcpStream) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut buffer = [0_u8; 4096];
    let mut header_end = None;
    let mut content_length = 0_usize;
    loop {
        let count = stream.read(&mut buffer).expect("read cloud API request");
        if count == 0 {
            break;
        }
        bytes.extend_from_slice(&buffer[..count]);
        if header_end.is_none() {
            if let Some(position) = find_subsequence(&bytes, b"\r\n\r\n") {
                header_end = Some(position + 4);
                let headers = String::from_utf8_lossy(&bytes[..position]);
                content_length = headers
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        if name.eq_ignore_ascii_case("content-length") {
                            value.trim().parse::<usize>().ok()
                        } else {
                            None
                        }
                    })
                    .unwrap_or(0);
            }
        }
        if header_end
            .map(|end| bytes.len() >= end + content_length)
            .unwrap_or(false)
        {
            break;
        }
        if bytes.len() > 1_000_000 {
            break;
        }
    }
    bytes
}

fn find_subsequence(bytes: &[u8], needle: &[u8]) -> Option<usize> {
    bytes.windows(needle.len()).position(|window| window == needle)
}

fn cloud_response_body(request: &[u8]) -> String {
    let request_text = String::from_utf8_lossy(request);
    let body = request_text.split("\r\n\r\n").nth(1).unwrap_or("");
    let json = serde_json::from_str::<serde_json::Value>(body).unwrap_or(serde_json::Value::Null);
    let prompt = json
        .get("messages")
        .and_then(|messages| messages.as_array())
        .and_then(|messages| messages.last())
        .and_then(|message| message.get("content"))
        .and_then(|content| content.as_str());
    let line_count = prompt
        .and_then(|prompt| prompt.split("Write exactly ").nth(1))
        .and_then(|rest| rest.split(' ').next())
        .and_then(|count| count.parse::<usize>().ok())
        .unwrap_or(1);
    let lyrics = (1..=line_count)
        .map(|index| format!("cloud lyric {}", index))
        .collect::<Vec<_>>()
        .join("\n");
    serde_json::json!({
        "choices": [
            {
                "message": {
                    "role": "assistant",
                    "content": lyrics
                }
            }
        ]
    })
    .to_string()
}
