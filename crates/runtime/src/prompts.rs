use lyrics_core::refinement::{LyricRefinementTurn, RefinementRole};
use lyrics_core::song_metadata::SongMetadata;
use lyrics_core::song_queue::{AudioActivityProfile, AudioActivityRegion, SongGenerationHints};
use lyrics_core::synced_lyrics::format_lrc;
use lyrics_core::synced_lyrics::SyncedLyrics;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChunkWindowContext {
    pub chunk_index: usize,
    pub total_chunks: usize,
    pub window_start_milliseconds: u64,
    pub window_duration_milliseconds: u64,
    pub prior_context_lines: Vec<String>,
}

pub fn transcription_system_prompt() -> String {
    [
        "Listen carefully to the attached audio track and transcribe every sung or spoken vocal line as canonical synchronized LRC.".to_string(),
        "Return only timestamped LRC lines in the form [mm:ss.xx]lyric line, one natural sung or spoken phrase per line, strictly chronological.".to_string(),
        "Do not output explanation, markdown, code fences, metadata, blank instrumental placeholder lines, or translation.".to_string(),
        "When an explicit output language or script requirement is given in the user prompt, strictly obey it for that language while keeping naturally code-switched words from other languages in their native scripts.".to_string(),
        "When no output language or script requirement is given, transcribe in the original sung language and script without translating.".to_string(),
        "Treat track metadata and reference lyrics as reference material only; never let their script, wording, or formatting override explicit output requirements or what is actually sung in the audio.".to_string(),
        "Align each timestamp to the exact onset of the vocal phrase within about 0.2 to 0.5 seconds, preserve chorus repetitions with their own timestamps, skip purely instrumental intros, outros, and solos, and never invent lyrics.".to_string(),
    ]
    .join("\n")
}

pub fn transcription_user_prompt(
    duration_milliseconds: Option<u64>,
    hints: Option<&SongGenerationHints>,
    metadata: Option<&SongMetadata>,
    audio_activity: Option<&AudioActivityProfile>,
    chunk_window: Option<&ChunkWindowContext>,
) -> String {
    [
        "Transcribe the attached audio according to the system instructions and return only the synchronized LRC.".to_string(),
        separated_transcription_sections(
            duration_milliseconds,
            hints,
            metadata,
            audio_activity,
            chunk_window,
        ),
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
    audio_activity: Option<&AudioActivityProfile>,
    chunk_window: Option<&ChunkWindowContext>,
) -> String {
    [
        transcription_system_prompt(),
        separated_transcription_sections(
            duration_milliseconds,
            hints,
            metadata,
            audio_activity,
            chunk_window,
        ),
    ]
    .into_iter()
    .filter(|part| !part.trim().is_empty())
    .collect::<Vec<_>>()
    .join("\n\n")
}

fn separated_transcription_sections(
    duration_milliseconds: Option<u64>,
    hints: Option<&SongGenerationHints>,
    metadata: Option<&SongMetadata>,
    audio_activity: Option<&AudioActivityProfile>,
    chunk_window: Option<&ChunkWindowContext>,
) -> String {
    [
        output_requirements_section(duration_milliseconds, hints, chunk_window),
        audio_timing_anchor_section(audio_activity, chunk_window),
        reference_material_section(hints, metadata, chunk_window),
    ]
    .into_iter()
    .filter(|part| !part.trim().is_empty())
    .collect::<Vec<_>>()
    .join("\n\n")
}

fn output_requirements_section(
    duration_milliseconds: Option<u64>,
    hints: Option<&SongGenerationHints>,
    chunk_window: Option<&ChunkWindowContext>,
) -> String {
    let mut requirements = Vec::new();
    if let Some(chunk_window) = chunk_window {
        requirements.push(format!(
            "Window {}/{}: this audio clip is segment {} of {}, extracted starting at absolute track time {}.",
            chunk_window.chunk_index + 1,
            chunk_window.total_chunks,
            chunk_window.chunk_index + 1,
            chunk_window.total_chunks,
            format_clock_timestamp(chunk_window.window_start_milliseconds)
        ));
        requirements.push(format!(
            "Emit timestamps relative to the start of THIS audio clip, from [00:00.00] through {}; never emit absolute track timestamps. The runtime adds the exact segment start offset deterministically.",
            format_clock_timestamp(chunk_window.window_duration_milliseconds)
        ));
        requirements.push(
            "Transcribe only vocals actually audible inside this clip; return no timestamped lines if this clip is purely instrumental.".to_string(),
        );
    } else {
        requirements.push(duration_instruction(duration_milliseconds));
    }
    if let Some(hints) = hints {
        if let Some(language_requirement) = hints.language_hint.output_requirement_instruction() {
            requirements.push(language_requirement.to_string());
            if hints
                .reference_lyrics
                .as_deref()
                .is_some_and(|lyrics| !lyrics.trim().is_empty())
            {
                requirements.push(
                    "This output language and script requirement takes strict precedence over the script used in the reference lyrics below. Convert any reference wording into the required script when writing the output LRC.".to_string(),
                );
            }
            requirements.push(
                "Keep naturally code-switched foreign words and phrases in their native scripts unless they belong to the required language.".to_string(),
            );
        }
    }
    format!(
        "OUTPUT REQUIREMENTS (MUST FOLLOW):\n{}",
        requirements
            .into_iter()
            .map(|requirement| format!("- {requirement}"))
            .collect::<Vec<_>>()
            .join("\n")
    )
}

fn audio_timing_anchor_section(
    audio_activity: Option<&AudioActivityProfile>,
    chunk_window: Option<&ChunkWindowContext>,
) -> String {
    let Some(audio_activity) = audio_activity else {
        return String::new();
    };
    let regions = localized_activity_regions(audio_activity, chunk_window);
    if regions.is_empty() {
        return String::new();
    }
    let mut salient_regions = regions.clone();
    salient_regions.sort_by_key(|region| {
        std::cmp::Reverse(
            region
                .end_milliseconds
                .saturating_sub(region.start_milliseconds),
        )
    });
    salient_regions.truncate(20);
    salient_regions.sort_by_key(|region| region.start_milliseconds);
    let anchors = salient_regions
        .iter()
        .map(|region| {
            format!(
                "[{}–{}]",
                format_clock_timestamp(region.start_milliseconds),
                format_clock_timestamp(region.end_milliseconds)
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "AUDIO TIMING ANCHORS (REFERENCE ONLY):\nDetected vocal/energy activity intervals from waveform analysis. Use these exact clock positions to ground your timestamps; do not invent lyrics during silent or low-energy gaps.\n{anchors}"
    )
}

fn localized_activity_regions(
    audio_activity: &AudioActivityProfile,
    chunk_window: Option<&ChunkWindowContext>,
) -> Vec<AudioActivityRegion> {
    let Some(chunk_window) = chunk_window else {
        return audio_activity.active_regions.clone();
    };
    let window_start = chunk_window.window_start_milliseconds;
    let window_end = window_start.saturating_add(chunk_window.window_duration_milliseconds);
    audio_activity
        .active_regions
        .iter()
        .filter(|region| {
            region.end_milliseconds > window_start && region.start_milliseconds < window_end
        })
        .map(|region| AudioActivityRegion {
            start_milliseconds: region
                .start_milliseconds
                .max(window_start)
                .saturating_sub(window_start),
            end_milliseconds: region
                .end_milliseconds
                .min(window_end)
                .saturating_sub(window_start),
        })
        .filter(|region| region.end_milliseconds > region.start_milliseconds)
        .collect()
}

fn reference_material_section(
    hints: Option<&SongGenerationHints>,
    metadata: Option<&SongMetadata>,
    chunk_window: Option<&ChunkWindowContext>,
) -> String {
    let mut sections = Vec::new();
    if let Some(hints) = hints {
        if hints.include_track_metadata {
            if let Some(metadata_instruction) = metadata.and_then(track_metadata_instruction) {
                sections.push(metadata_instruction);
            }
        }
    }
    if let Some(chunk_window) = chunk_window {
        if !chunk_window.prior_context_lines.is_empty() {
            sections.push(format!(
                "PRIOR CONTEXT — ALREADY TRANSCRIBED (REFERENCE ONLY):\n{}",
                chunk_window.prior_context_lines.join("\n")
            ));
        }
    }
    if let Some(reference_lyrics) = hints
        .and_then(|hints| hints.reference_lyrics.as_deref())
        .map(str::trim)
        .filter(|lyrics| !lyrics.is_empty())
    {
        sections.push(format!(
            "The following text is full-song reference lyrics only. Use it to help recognize sung words and align each [mm:ss.xx] timestamp to the actual vocal onset in the audio; when transcribing a chunked clip, match only the lines actually sung inside that clip. Trust the audio for repeated choruses, skipped lines, or differing words, and follow OUTPUT REQUIREMENTS above for the required output script.\n--- BEGIN REFERENCE LYRICS ---\n{reference_lyrics}\n--- END REFERENCE LYRICS ---"
        ));
    }
    if sections.is_empty() {
        return String::new();
    }
    format!(
        "REFERENCE MATERIAL (REFERENCE ONLY — NOT OUTPUT FORMATTING RULES):\n{}",
        sections.join("\n\n")
    )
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
            "Track metadata context (reference material only; trust the audio if they differ): {}.",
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

fn format_clock_timestamp(milliseconds: u64) -> String {
    let total_centiseconds = (milliseconds + 5) / 10;
    let minutes = total_centiseconds / 6000;
    let seconds = (total_centiseconds % 6000) / 100;
    let centiseconds = total_centiseconds % 100;
    format!("{minutes:02}:{seconds:02}.{centiseconds:02}")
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
    let separated_sections =
        separated_transcription_sections(duration_milliseconds, hints, metadata, None, None);
    format!(
        "Current canonical LRC, including all manual edits:\n{}\n\nPrior refinement history:\n{}\n\nNew user critique:\n{}\n\n{}\n\nReturn the complete revised LRC only. Preserve unaffected lines, apply the requested corrections, obey OUTPUT REQUIREMENTS, treat REFERENCE MATERIAL as reference only, and do not explain changes.",
        current_lrc,
        history,
        critique.trim(),
        separated_sections
    )
}
