use crate::cloud_llm::{apply_cloud_lyric_model, cloud_lyric_model_enabled};
use crate::external_llm::apply_external_lyric_model;
use anyhow::{Context, Result};
use lyrics_audio::analysis::analyze_audio;
use lyrics_audio::audio_file::{decode_audio, write_wav, AudioBuffer};
use lyrics_audio::mixing::{mix_mono_vocal, normalize};
use lyrics_audio::vocal_synth::synthesize_vocal;
use lyrics_core::music::MusicalAnalysis;
use lyrics_core::pipeline::{
    enhanced_lrc, generate_song_package, standard_lrc, GeneratedSong, GenerationPreferences,
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default)]
pub struct RuntimeExecutionOptions {
    pub llama_cli_path: Option<PathBuf>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PipelineArtifacts {
    pub analysis_json: PathBuf,
    pub lyrics_json: PathBuf,
    pub standard_lrc: PathBuf,
    pub enhanced_lrc: PathBuf,
    pub singing_metadata_json: PathBuf,
    pub vocal_wav: PathBuf,
    pub mixed_wav: PathBuf,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PipelineOutput {
    pub artifacts: PipelineArtifacts,
    pub generated: GeneratedSong,
    pub mixed_duration_seconds: f64,
}

pub fn run_offline_pipeline(
    input_audio_path: &Path,
    output_directory: &Path,
    preferences: &GenerationPreferences,
) -> Result<PipelineOutput> {
    run_offline_pipeline_with_reporter(input_audio_path, output_directory, preferences, |_, _| {})
}

pub fn run_offline_pipeline_with_reporter(
    input_audio_path: &Path,
    output_directory: &Path,
    preferences: &GenerationPreferences,
    report: impl Fn(lyrics_core::job::PipelineStage, f32),
) -> Result<PipelineOutput> {
    run_offline_pipeline_with_reporter_and_options(
        input_audio_path,
        output_directory,
        preferences,
        &RuntimeExecutionOptions::default(),
        report,
    )
}

pub fn run_offline_pipeline_with_reporter_and_options(
    input_audio_path: &Path,
    output_directory: &Path,
    preferences: &GenerationPreferences,
    options: &RuntimeExecutionOptions,
    report: impl Fn(lyrics_core::job::PipelineStage, f32),
) -> Result<PipelineOutput> {
    std::fs::create_dir_all(output_directory)?;
    report(lyrics_core::job::PipelineStage::Decode, 0.05);
    let backing = decode_audio(input_audio_path)
        .with_context(|| format!("failed to decode {}", input_audio_path.display()))?;
    report(lyrics_core::job::PipelineStage::AnalyzeMusic, 0.2);
    let analysis = analyze_audio(&backing);
    report(lyrics_core::job::PipelineStage::PlanVocalScore, 0.42);
    report(lyrics_core::job::PipelineStage::GenerateLyrics, 0.5);
    let deterministic = generate_song_package(&analysis, preferences);
    let generated = if cloud_lyric_model_enabled(preferences) {
        apply_cloud_lyric_model(&analysis, preferences, deterministic)
            .context("cloud lyric model generation failed")?
    } else {
        apply_external_lyric_model(
            &analysis,
            preferences,
            deterministic,
            options.llama_cli_path.as_deref(),
        )
    };
    report(lyrics_core::job::PipelineStage::ValidateLyrics, 0.58);
    report(lyrics_core::job::PipelineStage::RenderSinging, 0.72);
    let output = synthesize_and_write(output_directory, &analysis, generated, &backing)?;
    report(lyrics_core::job::PipelineStage::Export, 1.0);
    Ok(output)
}

pub fn rerender_singing_with_reporter(
    input_audio_path: &Path,
    output_directory: &Path,
    generated: GeneratedSong,
    report: impl Fn(lyrics_core::job::PipelineStage, f32),
) -> Result<PipelineOutput> {
    std::fs::create_dir_all(output_directory)?;
    report(lyrics_core::job::PipelineStage::Decode, 0.08);
    let backing = decode_audio(input_audio_path)
        .with_context(|| format!("failed to decode {}", input_audio_path.display()))?;
    report(lyrics_core::job::PipelineStage::AnalyzeMusic, 0.24);
    let analysis = analyze_audio(&backing);
    report(lyrics_core::job::PipelineStage::RenderSinging, 0.58);
    let output = synthesize_and_write(output_directory, &analysis, generated, &backing)?;
    report(lyrics_core::job::PipelineStage::Export, 1.0);
    Ok(output)
}

fn synthesize_and_write(
    output_directory: &Path,
    analysis: &MusicalAnalysis,
    generated: GeneratedSong,
    backing: &AudioBuffer,
) -> Result<PipelineOutput> {
    let vocal_sample_rate = 44_100;
    let vocal_samples = synthesize_vocal(&generated.singing_metadata, vocal_sample_rate);
    let mut mixed = mix_mono_vocal(backing, &vocal_samples, vocal_sample_rate, 0.82, 0.95);
    normalize(&mut mixed, 0.94);
    let artifacts = artifact_paths(output_directory);
    write_json(&artifacts.analysis_json, analysis)?;
    write_json(&artifacts.lyrics_json, &generated.lyrics)?;
    write_json(&artifacts.singing_metadata_json, &generated.singing_metadata)?;
    std::fs::write(&artifacts.standard_lrc, standard_lrc(&generated.lyrics))?;
    std::fs::write(&artifacts.enhanced_lrc, enhanced_lrc(&generated.lyrics))?;
    write_wav(
        &artifacts.vocal_wav,
        &AudioBuffer {
            sample_rate: vocal_sample_rate,
            channels: 1,
            planar_samples: vec![vocal_samples],
        },
    )?;
    write_wav(&artifacts.mixed_wav, &mixed)?;
    Ok(PipelineOutput {
        artifacts,
        generated,
        mixed_duration_seconds: mixed.duration_seconds(),
    })
}

fn artifact_paths(output_directory: &Path) -> PipelineArtifacts {
    PipelineArtifacts {
        analysis_json: output_directory.join("analysis.json"),
        lyrics_json: output_directory.join("lyrics.json"),
        standard_lrc: output_directory.join("lyrics.lrc"),
        enhanced_lrc: output_directory.join("lyrics.enhanced.lrc"),
        singing_metadata_json: output_directory.join("singing-metadata.json"),
        vocal_wav: output_directory.join("vocal.wav"),
        mixed_wav: output_directory.join("mixed.wav"),
    }
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, serde_json::to_string_pretty(value)?)?;
    Ok(())
}
