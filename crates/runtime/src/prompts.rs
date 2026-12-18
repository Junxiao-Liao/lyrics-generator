use lyrics_core::refinement::{LyricRefinementTurn, RefinementRole};
use lyrics_core::song_metadata::SongMetadata;
use lyrics_core::song_queue::SongGenerationHints;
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

pub fn transcription_user_prompt(
    duration_milliseconds: Option<u64>,
    hints: Option<&SongGenerationHints>,
    metadata: Option<&SongMetadata>,
) -> String {
    [
        format!(
            "Transcribe the attached audio according to the system instructions and return only the synchronized LRC. {}",
            duration_instruction(duration_milliseconds)
        ),
        generation_hint_instructions(hints, metadata),
    ]
    .into_iter()
    .filter(|part| !part.trim().is_empty())
    .collect::<Vec<_>>()
    .join("\n\n")
}

pub fn transcription_prompt(
    duration_milliseconds: Option<u64>,
    hints: Option<&SongGenerationHints>,
    metadata: Option<&SongMetadata>,
) -> String {
    [
        transcription_system_prompt(),
        duration_instruction(duration_milliseconds),
        generation_hint_instructions(hints, metadata),
    ]
    .into_iter()
    .filter(|part| !part.trim().is_empty())
    .collect::<Vec<_>>()
    .join("\n")
}

fn generation_hint_instructions(
    hints: Option<&SongGenerationHints>,
    metadata: Option<&SongMetadata>,
) -> String {
    let Some(hints) = hints.filter(|hints| hints.has_any_hint()) else {
        return String::new();
    };
    let mut instructions = Vec::new();
    let language_hint = hints.language_hint.trim();
    if !language_hint.is_empty() {
        instructions.push(format!(
            "Language and script guidance: prioritize {language_hint}. Keep any code-switched phrases in their original language and script."
        ));
    }
    if hints.include_track_metadata {
        if let Some(metadata_instruction) = metadata.and_then(track_metadata_instruction) {
            instructions.push(metadata_instruction);
        }
    }
    if let Some(reference_lyrics) = hints
        .reference_lyrics
        .as_deref()
        .map(str::trim)
        .filter(|lyrics| !lyrics.is_empty())
    {
        instructions.push(format!(
            "Reference lyrics alignment guidance: use the following reference lyrics as the textual ground truth and align each [mm:ss.xx] timestamp to the actual vocal onset in the audio. Choruses and repeated sections in the audio may repeat lines from the reference text; emit every sung repetition with its own timestamp and skip purely instrumental parts. Preserve the exact script and wording of the reference lyrics unless the audio clearly sings a different word.\nReference lyrics:\n{reference_lyrics}"
        ));
    }
    instructions.join("\n\n")
}

fn track_metadata_instruction(metadata: &SongMetadata) -> Option<String> {
    let details = [
        metadata
            .title
            .as_deref()
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .map(|title| format!("title={title}")),
        metadata
            .artist
            .as_deref()
            .map(str::trim)
            .filter(|artist| !artist.is_empty())
            .map(|artist| format!("artist={artist}")),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>();
    (!details.is_empty()).then(|| {
        format!(
            "Track metadata context (for reference only; trust the audio if they differ): {}.",
            details.join(", ")
        )
    })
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
    hints: Option<&SongGenerationHints>,
    metadata: Option<&SongMetadata>,
) -> String {
    format!(
        "{}\n\n{}",
        transcription_system_prompt(),
        refinement_user_prompt(
            lyrics,
            critique,
            refinement_history,
            duration_milliseconds,
            hints,
            metadata
        )
    )
}

pub fn refinement_user_prompt(
    lyrics: &SyncedLyrics,
    critique: &str,
    refinement_history: &[LyricRefinementTurn],
    duration_milliseconds: Option<u64>,
    hints: Option<&SongGenerationHints>,
    metadata: Option<&SongMetadata>,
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
    let hint_instructions = generation_hint_instructions(hints, metadata);
    let hint_section = if hint_instructions.is_empty() {
        String::new()
    } else {
        format!("Generation context to preserve:\n{hint_instructions}\n\n")
    };
    format!(
        "Current canonical LRC, including all manual edits:\n{}\n\nPrior refinement history:\n{}\n\nNew user critique:\n{}\n\n{}{}\nReturn the complete revised LRC only. Preserve unaffected lines, apply the requested corrections, and do not explain changes.",
        current_lrc,
        history,
        critique.trim(),
        hint_section,
        duration_instruction(duration_milliseconds)
    )
}
