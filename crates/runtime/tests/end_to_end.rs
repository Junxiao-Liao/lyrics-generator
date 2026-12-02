use lyrics_audio::audio_file::{write_wav, AudioBuffer};
use lyrics_core::lyrics::ValidationSeverity;
use lyrics_core::pipeline::{GenerationPreferences, RhythmDensity};
use lyrics_runtime::orchestrator::run_offline_pipeline;

#[test]
fn offline_pipeline_produces_aligned_lyrics_and_mixed_song() {
    let temporary = tempfile::tempdir().expect("temporary directory");
    let input_path = temporary.path().join("instrumental.wav");
    let output_directory = temporary.path().join("output");
    let sample_rate = 22_050;
    let duration_seconds = 12.0;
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
    write_wav(&input_path, &input).expect("write input wav");
    let preferences = GenerationPreferences {
        density: RhythmDensity::Balanced,
        ..GenerationPreferences::default()
    };
    let output = run_offline_pipeline(&input_path, &output_directory, &preferences)
        .expect("offline pipeline completes");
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
