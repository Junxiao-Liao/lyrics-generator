use crate::audio_api::{
    transcribe_audio_with_context, NoTimestampedLyrics, StreamEvent, StreamEventHandler,
    TranscriptionContext,
};
use crate::prompts::ChunkWindowContext;
use anyhow::{bail, Result};
use lyrics_audio::audio_chunking::{slice_audio_chunk_to_prepared_audio, AudioChunkWindow};
use lyrics_audio::audio_preparation::DecodedMonoAudio;
use lyrics_core::api_provider::ApiProviderProfile;
use lyrics_core::song_queue::AudioActivityProfile;
use lyrics_core::synced_lyrics::{format_lrc, SyncedLyricLine, SyncedLyrics};
use std::collections::HashMap;
use std::sync::atomic::AtomicBool;

use crate::api_keys::ResolvedApiKey;

pub struct ChunkedTranscriptionInput<'a> {
    pub decoded_audio: &'a DecodedMonoAudio,
    pub windows: &'a [AudioChunkWindow],
    pub audio_activity: &'a AudioActivityProfile,
}

#[derive(Debug, Clone)]
pub struct ChunkLyricsSegment {
    pub window: AudioChunkWindow,
    pub lyrics: SyncedLyrics,
}

pub fn transcribe_audio_in_chunks<'stream>(
    profile: &ApiProviderProfile,
    api_key: Option<&ResolvedApiKey>,
    input: ChunkedTranscriptionInput<'_>,
    transcription_context: TranscriptionContext<'_>,
    cancellation: Option<&AtomicBool>,
    on_event: Option<&'stream mut StreamEventHandler<'stream>>,
) -> Result<SyncedLyrics> {
    let mut on_event = on_event;
    let mut segments = Vec::new();
    let mut prior_context_lines = Vec::new();
    let mut latest_partial_snapshot = String::new();
    for window in input.windows {
        emit_chunk_progress(&mut on_event, window.index, window.total_chunks);
        let prepared_chunk = slice_audio_chunk_to_prepared_audio(input.decoded_audio, window)?;
        let chunk_window = ChunkWindowContext {
            chunk_index: window.index,
            total_chunks: window.total_chunks,
            window_start_milliseconds: window.start_milliseconds,
            window_duration_milliseconds: window
                .end_milliseconds
                .saturating_sub(window.start_milliseconds),
            prior_context_lines: prior_context_lines.clone(),
        };
        let transcription_result = {
            let mut forwarding_callback = |event: StreamEvent<'_>| {
                let event = match event {
                    StreamEvent::TranscriptChunk {
                        kind,
                        reasoning_summary,
                        text,
                        ..
                    } => StreamEvent::TranscriptChunk {
                        clip_index: Some(window.index),
                        kind,
                        reasoning_summary,
                        text,
                    },
                    StreamEvent::PartialLyricsDelta(_) | StreamEvent::PartialLyricsSnapshot(_) => {
                        return;
                    }
                    event => event,
                };
                if let Some(callback) = on_event.as_mut() {
                    callback(event);
                }
            };
            let event_handler: &mut StreamEventHandler<'_> = &mut forwarding_callback;
            transcribe_audio_with_context(
                profile,
                api_key,
                &prepared_chunk,
                TranscriptionContext {
                    audio_activity: Some(input.audio_activity),
                    chunk_window: Some(&chunk_window),
                    ..transcription_context
                },
                cancellation,
                Some(event_handler),
            )
        };
        let chunk_lyrics = match transcription_result {
            Ok(lyrics) => lyrics,
            Err(error) if error.downcast_ref::<NoTimestampedLyrics>().is_some() => SyncedLyrics {
                detected_language: None,
                lines: Vec::new(),
            },
            Err(error) => return Err(error),
        };
        let shifted_chunk_lyrics =
            shift_lyrics_by_milliseconds(&chunk_lyrics, window.start_milliseconds);
        if !shifted_chunk_lyrics.lines.is_empty() {
            prior_context_lines = shifted_chunk_lyrics
                .lines
                .iter()
                .map(|line| line.text.trim())
                .filter(|line| !line.is_empty())
                .map(ToOwned::to_owned)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .take(3)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
        }
        segments.push(ChunkLyricsSegment {
            window: window.clone(),
            lyrics: chunk_lyrics,
        });
        if let Some(snapshot) =
            stitch_chunked_lyrics(&segments, input.decoded_audio.duration_milliseconds())
                .ok()
                .filter(|lyrics| !lyrics.lines.is_empty())
                .map(|lyrics| format_lrc(&lyrics, None))
        {
            if snapshot != latest_partial_snapshot {
                latest_partial_snapshot = snapshot.clone();
                if let Some(callback) = on_event.as_mut() {
                    callback(StreamEvent::PartialLyricsSnapshot(&snapshot));
                }
            }
        }
        emit_chunk_progress(&mut on_event, window.index + 1, window.total_chunks);
    }
    stitch_chunked_lyrics(&segments, input.decoded_audio.duration_milliseconds())
}

fn emit_chunk_progress(
    on_event: &mut Option<&mut StreamEventHandler<'_>>,
    completed_chunks: usize,
    total_chunks: usize,
) {
    if let Some(callback) = on_event.as_mut() {
        callback(StreamEvent::ChunkProgress {
            completed_chunks,
            total_chunks,
        });
    }
}

fn shift_lyrics_by_milliseconds(lyrics: &SyncedLyrics, offset_milliseconds: u64) -> SyncedLyrics {
    let mut shifted = lyrics.clone();
    for line in &mut shifted.lines {
        line.start_milliseconds = line.start_milliseconds.saturating_add(offset_milliseconds);
        line.end_milliseconds = line
            .end_milliseconds
            .map(|end| end.saturating_add(offset_milliseconds));
    }
    shifted
}

pub fn stitch_chunked_lyrics(
    chunk_results: &[ChunkLyricsSegment],
    track_duration_milliseconds: u64,
) -> Result<SyncedLyrics> {
    let mut candidates = Vec::new();
    for segment in chunk_results {
        for line in &segment.lyrics.lines {
            let shifted_start = line
                .start_milliseconds
                .saturating_add(segment.window.start_milliseconds);
            let shifted_end = line
                .end_milliseconds
                .map(|end| end.saturating_add(segment.window.start_milliseconds));
            if shifted_start > segment.window.end_milliseconds.saturating_add(500)
                || shifted_start > track_duration_milliseconds
            {
                continue;
            }
            let authoritative = shifted_start >= segment.window.keep_start_milliseconds
                && (shifted_start < segment.window.keep_end_milliseconds
                    || (shifted_start == segment.window.keep_end_milliseconds
                        && segment.window.keep_end_milliseconds == track_duration_milliseconds));
            let distance_from_window_edge_milliseconds = shifted_start
                .saturating_sub(segment.window.start_milliseconds)
                .min(
                    segment
                        .window
                        .end_milliseconds
                        .saturating_sub(shifted_start),
                );
            candidates.push(ShiftedLineCandidate {
                line: SyncedLyricLine {
                    id: line.id,
                    start_milliseconds: shifted_start,
                    end_milliseconds: shifted_end,
                    text: line.text.clone(),
                },
                chunk_index: segment.window.index,
                authoritative,
                distance_from_window_edge_milliseconds,
            });
        }
    }
    let mut accepted = Vec::<ShiftedLineCandidate>::new();
    for candidate in candidates {
        let duplicate_index = accepted.iter().position(|existing| {
            existing.chunk_index != candidate.chunk_index
                && lines_are_overlap_duplicates(&existing.line, &candidate.line)
        });
        if let Some(duplicate_index) = duplicate_index {
            let existing_is_authoritative = accepted[duplicate_index].authoritative;
            let candidate_is_better_interior = candidate.authoritative == existing_is_authoritative
                && candidate.distance_from_window_edge_milliseconds
                    > accepted[duplicate_index].distance_from_window_edge_milliseconds;
            if (candidate.authoritative && !existing_is_authoritative)
                || candidate_is_better_interior
            {
                accepted[duplicate_index] = candidate;
            }
        } else {
            accepted.push(candidate);
        }
    }
    accepted.sort_by_key(|candidate| (candidate.line.start_milliseconds, candidate.chunk_index));
    let mut lines = accepted
        .into_iter()
        .map(|candidate| candidate.line)
        .collect::<Vec<_>>();
    if lines.is_empty() {
        bail!("chunked transcription did not produce timestamped lyrics");
    }
    let starts = lines
        .iter()
        .map(|line| line.start_milliseconds)
        .collect::<Vec<_>>();
    for (index, line) in lines.iter_mut().enumerate() {
        if let Some(next_start) = starts.get(index + 1) {
            line.end_milliseconds = Some(*next_start);
        } else {
            line.end_milliseconds = line
                .end_milliseconds
                .filter(|end| *end > line.start_milliseconds)
                .map(|end| end.min(track_duration_milliseconds));
        }
    }
    let detected_language = chunk_results
        .iter()
        .find_map(|segment| segment.lyrics.detected_language.clone());
    Ok(SyncedLyrics {
        detected_language,
        lines,
    })
}

#[derive(Debug, Clone)]
struct ShiftedLineCandidate {
    line: SyncedLyricLine,
    chunk_index: usize,
    authoritative: bool,
    distance_from_window_edge_milliseconds: u64,
}

fn lines_are_overlap_duplicates(left: &SyncedLyricLine, right: &SyncedLyricLine) -> bool {
    if left.start_milliseconds.abs_diff(right.start_milliseconds) > 3_500 {
        return false;
    }
    let left_text = normalize_duplicate_text(&left.text);
    let right_text = normalize_duplicate_text(&right.text);
    if left_text.is_empty() || right_text.is_empty() {
        return false;
    }
    text_similarity(&left_text, &right_text) >= 0.70
}

fn normalize_duplicate_text(text: &str) -> String {
    text.chars()
        .filter(|character| character.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn text_similarity(left: &str, right: &str) -> f32 {
    if left == right {
        return 1.0;
    }
    bigram_dice_similarity(left, right).max(levenshtein_similarity(left, right))
}

fn bigram_dice_similarity(left: &str, right: &str) -> f32 {
    let left_chars = left.chars().collect::<Vec<_>>();
    let right_chars = right.chars().collect::<Vec<_>>();
    if left_chars.len() < 2 || right_chars.len() < 2 {
        return usize::from(left_chars == right_chars) as f32;
    }
    let mut right_bigrams = HashMap::new();
    for bigram in right_chars.windows(2) {
        *right_bigrams
            .entry((bigram[0], bigram[1]))
            .or_insert(0usize) += 1;
    }
    let mut intersections = 0usize;
    for bigram in left_chars.windows(2) {
        let key = (bigram[0], bigram[1]);
        if let Some(count) = right_bigrams.get_mut(&key) {
            if *count > 0 {
                *count -= 1;
                intersections += 1;
            }
        }
    }
    2.0 * intersections as f32 / (left_chars.len() + right_chars.len() - 2) as f32
}

fn levenshtein_similarity(left: &str, right: &str) -> f32 {
    let left_chars = left.chars().collect::<Vec<_>>();
    let right_chars = right.chars().collect::<Vec<_>>();
    if left_chars.is_empty() || right_chars.is_empty() {
        return 0.0;
    }
    let mut previous = (0..=right_chars.len()).collect::<Vec<_>>();
    let mut current = vec![0; right_chars.len() + 1];
    for (left_index, left_character) in left_chars.iter().enumerate() {
        current[0] = left_index + 1;
        for (right_index, right_character) in right_chars.iter().enumerate() {
            let substitution =
                previous[right_index] + usize::from(left_character != right_character);
            current[right_index + 1] = (previous[right_index + 1] + 1)
                .min(current[right_index] + 1)
                .min(substitution);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    let distance = previous[right_chars.len()];
    1.0 - distance as f32 / left_chars.len().max(right_chars.len()) as f32
}
