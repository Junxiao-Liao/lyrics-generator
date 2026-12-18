use lyrics_core::refinement::{LyricRefinementTurn, RefinementRole};
use lyrics_core::synced_lyrics::format_lrc;
use lyrics_core::synced_lyrics::SyncedLyrics;

pub fn transcription_system_prompt() -> String {
    [
        "Listen carefully to the attached audio track and transcribe every sung or spoken vocal line as canonical synchronized LRC.".to_string(),
        "Return only timestamped LRC lines in the form [mm:ss.xx]lyric line, one natural sung or spoken phrase per line, strictly chronological.".to_string(),
        "Do not output explanation, markdown, code fences, metadata, blank instrumental placeholder lines, or translation.".to_string(),
        "Transcribe strictly in the original language or languages using their native scripts, including code-switching and mixed languages; Auto language detection means detecting the language, never translating it.".to_string(),
        "Align each timestamp to the exact onset of the vocal phrase within about 0.2 to 0.5 seconds, preserve chorus repetitions with their own timestamps, skip purely instrumental intros, outros, and solos, and never invent lyrics.".to_string(),
    ]
    .join("\n")
}

pub fn transcription_user_prompt(duration_milliseconds: Option<u64>) -> String {
    format!(
        "Transcribe the attached audio according to the system instructions and return only the synchronized LRC. {}",
        duration_instruction(duration_milliseconds)
    )
}

pub fn transcription_prompt(duration_milliseconds: Option<u64>) -> String {
    [
        transcription_system_prompt(),
        duration_instruction(duration_milliseconds),
    ]
    .join("\n")
}

fn duration_instruction(duration_milliseconds: Option<u64>) -> String {
    duration_milliseconds
        .map(|duration| {
            let total_seconds = duration.div_ceil(1_000);
            format!(
                "The audio duration is {:02}:{:02}; never emit timestamps beyond that duration.",
                total_seconds / 60,
                total_seconds % 60
            )
        })
        .unwrap_or_else(|| "Never emit timestamps beyond the actual audio duration.".to_string())
}

pub fn refinement_prompt(
    lyrics: &SyncedLyrics,
    critique: &str,
    refinement_history: &[LyricRefinementTurn],
    duration_milliseconds: Option<u64>,
) -> String {
    format!(
        "{}\n\n{}",
        transcription_system_prompt(),
        refinement_user_prompt(lyrics, critique, refinement_history, duration_milliseconds)
    )
}

pub fn refinement_user_prompt(
    lyrics: &SyncedLyrics,
    critique: &str,
    refinement_history: &[LyricRefinementTurn],
    duration_milliseconds: Option<u64>,
) -> String {
    let current_lrc = format_lrc(lyrics, None);
    let history = if refinement_history.is_empty() {
        "No prior refinement history.".to_string()
    } else {
        refinement_history
            .iter()
            .enumerate()
            .map(|(index, turn)| {
                let role = match turn.role {
                    RefinementRole::User => "User",
                    RefinementRole::Assistant => "Assistant",
                };
                format!("{}. {}: {}", index + 1, role, turn.message)
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    format!(
        "Current canonical LRC, including all manual edits:\n{}\n\nPrior refinement history:\n{}\n\nNew user critique:\n{}\n\n{}\nReturn the complete revised LRC only. Preserve unaffected lines, apply the requested corrections, and do not explain changes.",
        current_lrc,
        history,
        critique.trim(),
        duration_instruction(duration_milliseconds)
    )
}
