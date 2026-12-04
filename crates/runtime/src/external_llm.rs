use anyhow::{Context, Result};
use lyrics_core::lyrics::{phoneme_for_syllable, split_syllables, AlignedSyllable, LyricLine};
use lyrics_core::music::MusicalAnalysis;
use lyrics_core::pipeline::{fit_text_to_slot_count, GeneratedSong, GenerationPreferences};
use std::path::{Path, PathBuf};
use std::process::Command;

pub fn apply_external_lyric_model(
    analysis: &MusicalAnalysis,
    preferences: &GenerationPreferences,
    mut generated: GeneratedSong,
    llama_cli_path: Option<&Path>,
) -> GeneratedSong {
    let Some(model_path) = preferences.lyric_model_path.clone() else {
        return generated;
    };
    if !model_path.exists() {
        return generated;
    }
    let line_count = generated.lyrics.lines.len();
    if line_count == 0 {
        return generated;
    }
    let syllable_counts = generated
        .lyrics
        .lines
        .iter()
        .map(|line| line.syllables.len())
        .collect::<Vec<_>>();
    let prompt = lyric_prompt(analysis, preferences, &syllable_counts);
    let Ok(text) = invoke_llama_cpp(&model_path, &prompt, llama_cli_path) else {
        return generated;
    };
    let lines = parse_lines(&text, line_count);
    if lines.is_empty() {
        return generated;
    }
    for (line, text) in generated.lyrics.lines.iter_mut().zip(lines) {
        replace_line_text(line, &text, &generated.lyrics.language);
    }
    generated.singing_metadata = lyrics_core::pipeline::singing_metadata(&generated.lyrics);
    generated.validation_issues = lyrics_core::lyrics::validate_alignment(&generated.lyrics);
    generated
}

pub(crate) fn lyric_prompt(
    analysis: &MusicalAnalysis,
    preferences: &GenerationPreferences,
    syllable_counts: &[usize],
) -> String {
    let syllable_requirements = syllable_counts
        .iter()
        .enumerate()
        .map(|(index, count)| format!("{}:{}", index + 1, count))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "Write exactly {} original song lyric lines. Language: {}. Theme: {}. Tempo: {:.1} BPM. Musical mode: {:?}. Mandatory syllable count for each line as line:syllables: {}. For Chinese, count each syllabic character as one syllable. Lines must be singable, concise, non-infringing, and must not reuse existing song lyrics. Return only the lines, one per line, without numbering or explanation.",
        syllable_counts.len(),
        preferences.language.code(),
        preferences.theme,
        analysis.beat_grid.tempo_bpm,
        analysis.key.mode,
        syllable_requirements
    )
}

fn invoke_llama_cpp(model_path: &Path, prompt: &str, llama_cli_path: Option<&Path>) -> Result<String> {
    let executable = llama_cli_path
        .map(|path| path.as_os_str().to_os_string())
        .or_else(|| std::env::var_os("LYRICS_LLAMA_CLI"))
        .unwrap_or_else(|| "llama-cli".into());
    let output = Command::new(executable)
        .arg("-m")
        .arg(model_path)
        .arg("-p")
        .arg(prompt)
        .arg("-n")
        .arg("512")
        .arg("--temp")
        .arg("0.8")
        .arg("--no-display-prompt")
        .output()
        .context("failed to execute llama-cpp lyric sidecar")?;
    if !output.status.success() {
        anyhow::bail!("llama-cpp lyric sidecar failed: {}", String::from_utf8_lossy(&output.stderr));
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

pub(crate) fn parse_lines(text: &str, expected: usize) -> Vec<String> {
    text.lines()
        .map(|line| {
            line.trim()
                .trim_start_matches(|character: char| character.is_ascii_digit())
                .trim_start_matches(['.', '-', ')', ' '])
                .trim()
                .to_string()
        })
        .filter(|line| !line.is_empty())
        .take(expected)
        .collect()
}

pub(crate) fn replace_line_text(
    line: &mut LyricLine,
    text: &str,
    language: &lyrics_core::lyrics::LyricLanguage,
) {
    let original_slots = line
        .syllables
        .iter()
        .map(|syllable| {
            (
                syllable.start_seconds,
                syllable.duration_seconds,
                syllable.midi_pitch,
                syllable.strong_beat,
            )
        })
        .collect::<Vec<_>>();
    if original_slots.is_empty() {
        return;
    }
    let fitted_text = fit_text_to_slot_count(text, original_slots.len(), language);
    let syllable_texts = split_syllables(&fitted_text, language);
    if syllable_texts.is_empty() {
        return;
    }
    line.text = fitted_text;
    line.syllables = syllable_texts
        .iter()
        .take(original_slots.len())
        .enumerate()
        .map(|(index, syllable_text)| {
            let (start_seconds, duration_seconds, midi_pitch, strong_beat) = original_slots[index];
            AlignedSyllable {
                text: syllable_text.clone(),
                phoneme: phoneme_for_syllable(syllable_text, language),
                start_seconds,
                duration_seconds,
                midi_pitch,
                strong_beat,
            }
        })
        .collect();
    line.user_edited = false;
}

pub fn cached_model_file(cache_root: &Path, repository: &str, revision: &str, file: &str) -> PathBuf {
    cache_root
        .join(repository.replace('/', "__"))
        .join(revision)
        .join(file)
}
