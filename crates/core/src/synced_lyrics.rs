use crate::song_metadata::SongMetadata;
use serde::{Deserialize, Serialize};
use std::fmt::{Display, Formatter};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncedLyricLine {
    pub id: Uuid,
    pub start_milliseconds: u64,
    pub end_milliseconds: Option<u64>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncedLyrics {
    pub detected_language: Option<String>,
    pub lines: Vec<SyncedLyricLine>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LyricParseError {
    NoTimestampedLines,
    InvalidTimestamp(String),
}

impl Display for LyricParseError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoTimestampedLines => write!(formatter, "no timestamped lyric lines found"),
            Self::InvalidTimestamp(timestamp) => {
                write!(formatter, "invalid lyric timestamp [{timestamp}]")
            }
        }
    }
}

impl std::error::Error for LyricParseError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LyricValidationSeverity {
    Error,
    Warning,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LyricValidationIssue {
    pub severity: LyricValidationSeverity,
    pub line_index: Option<usize>,
    pub code: String,
    pub message: String,
}

pub fn parse_lrc(input: &str) -> Result<SyncedLyrics, LyricParseError> {
    let mut lines = Vec::new();
    for raw_line in input.lines() {
        let line = raw_line.trim();
        if line.is_empty() || is_metadata_line(line) {
            continue;
        }
        let mut remaining = line;
        let mut timestamps = Vec::new();
        while remaining.starts_with('[') {
            let Some(closing_index) = remaining.find(']') else {
                break;
            };
            let tag = &remaining[1..closing_index];
            match parse_timestamp_tag(tag) {
                Ok(timestamp) => {
                    timestamps.push(timestamp);
                    remaining = &remaining[closing_index + 1..];
                }
                Err(error) => {
                    if timestamps.is_empty() {
                        break;
                    }
                    return Err(error);
                }
            }
        }
        if timestamps.is_empty() {
            continue;
        }
        let text = remaining.trim().to_string();
        for timestamp in timestamps {
            lines.push(SyncedLyricLine {
                id: Uuid::new_v4(),
                start_milliseconds: timestamp,
                end_milliseconds: None,
                text: text.clone(),
            });
        }
    }
    if lines.is_empty() {
        return Err(LyricParseError::NoTimestampedLines);
    }
    lines.sort_by_key(|line| line.start_milliseconds);
    infer_line_endings(&mut lines);
    Ok(SyncedLyrics {
        detected_language: None,
        lines,
    })
}

pub fn format_lrc(lyrics: &SyncedLyrics, metadata: Option<&SongMetadata>) -> String {
    let mut output = String::new();
    if let Some(metadata) = metadata {
        if let Some(title) = metadata
            .title
            .as_ref()
            .filter(|value| !value.trim().is_empty())
        {
            output.push_str(&format!("[ti:{}]\n", lrc_safe_text(title)));
        }
        if let Some(artist) = metadata
            .artist
            .as_ref()
            .filter(|value| !value.trim().is_empty())
        {
            output.push_str(&format!("[ar:{}]\n", lrc_safe_text(artist)));
        }
        if let Some(album) = metadata
            .album
            .as_ref()
            .filter(|value| !value.trim().is_empty())
        {
            output.push_str(&format!("[al:{}]\n", lrc_safe_text(album)));
        }
    }
    let mut lines = lyrics.lines.clone();
    lines.sort_by_key(|line| line.start_milliseconds);
    for line in lines {
        output.push_str(&format_lrc_timestamp(line.start_milliseconds));
        output.push_str(&lrc_safe_text(&line.text));
        output.push('\n');
    }
    output
}

pub fn format_plain_text(lyrics: &SyncedLyrics) -> String {
    let mut lines = lyrics.lines.clone();
    lines.sort_by_key(|line| line.start_milliseconds);
    lines
        .iter()
        .map(|line| line.text.trim())
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn lrc_safe_text(text: &str) -> String {
    text.trim().replace(['\r', '\n'], " ")
}

pub fn parse_lrc_timestamp(input: &str) -> Result<u64, LyricParseError> {
    let trimmed = input.trim();
    let tag = trimmed
        .strip_prefix('[')
        .and_then(|value| value.strip_suffix(']'))
        .unwrap_or(trimmed);
    parse_timestamp_tag(tag)
}

pub fn format_lrc_timestamp(milliseconds: u64) -> String {
    let total_centiseconds = (milliseconds + 5) / 10;
    let minutes = total_centiseconds / 6000;
    let seconds = (total_centiseconds % 6000) / 100;
    let centiseconds = total_centiseconds % 100;
    format!("[{minutes:02}:{seconds:02}.{centiseconds:02}]")
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LyricChangeCounts {
    pub edited_text_lines: usize,
    pub shifted_timestamps: usize,
    pub added_lines: usize,
    pub removed_lines: usize,
}

impl LyricChangeCounts {
    pub fn affected_line_count(self) -> usize {
        self.edited_text_lines + self.added_lines + self.removed_lines
    }
}

pub fn count_lyric_changes(before: &SyncedLyrics, after: &SyncedLyrics) -> LyricChangeCounts {
    let paired_counts = before.lines.iter().zip(after.lines.iter()).fold(
        (0usize, 0usize),
        |(edited, shifted), (before_line, after_line)| {
            (
                edited + usize::from(before_line.text.trim() != after_line.text.trim()),
                shifted
                    + usize::from(before_line.start_milliseconds != after_line.start_milliseconds),
            )
        },
    );
    LyricChangeCounts {
        edited_text_lines: paired_counts.0,
        shifted_timestamps: paired_counts.1,
        added_lines: after.lines.len().saturating_sub(before.lines.len()),
        removed_lines: before.lines.len().saturating_sub(after.lines.len()),
    }
}

pub fn shift_all_timestamps(lyrics: &SyncedLyrics, offset_milliseconds: i64) -> SyncedLyrics {
    let shift = |value: u64| -> u64 { value.saturating_add_signed(offset_milliseconds) };
    let mut shifted = lyrics.clone();
    for line in &mut shifted.lines {
        line.start_milliseconds = shift(line.start_milliseconds);
        line.end_milliseconds = line.end_milliseconds.map(shift);
    }
    shifted
}

pub fn shift_timestamps_from_index(
    lyrics: &SyncedLyrics,
    start_index: usize,
    offset_milliseconds: i64,
) -> SyncedLyrics {
    let mut shifted = lyrics.clone();
    if start_index >= shifted.lines.len() {
        return shifted;
    }
    for line in &mut shifted.lines[start_index..] {
        line.start_milliseconds = line
            .start_milliseconds
            .saturating_add_signed(offset_milliseconds);
        line.end_milliseconds = line
            .end_milliseconds
            .map(|end| end.saturating_add_signed(offset_milliseconds));
    }
    let mut minimum_start = start_index
        .checked_sub(1)
        .and_then(|previous| shifted.lines.get(previous))
        .map(|line| line.start_milliseconds.saturating_add(1))
        .unwrap_or(0);
    for line in &mut shifted.lines[start_index..] {
        if line.start_milliseconds < minimum_start {
            line.start_milliseconds = minimum_start;
        }
        minimum_start = line.start_milliseconds.saturating_add(1);
    }
    recompute_inferred_line_endings(&mut shifted.lines);
    shifted
}

pub fn snap_timestamps_to_onsets(
    lyrics: &SyncedLyrics,
    onset_milliseconds: &[u64],
    max_snap_distance_milliseconds: u64,
) -> SyncedLyrics {
    let mut snapped = lyrics.clone();
    if onset_milliseconds.is_empty() {
        return snapped;
    }
    for index in 0..snapped.lines.len() {
        let current = snapped.lines[index].start_milliseconds;
        let Some(nearest_onset) = onset_milliseconds
            .iter()
            .copied()
            .min_by_key(|onset| onset.abs_diff(current))
        else {
            continue;
        };
        if nearest_onset.abs_diff(current) > max_snap_distance_milliseconds {
            continue;
        }
        let earliest_allowed = index
            .checked_sub(1)
            .and_then(|previous| snapped.lines.get(previous))
            .map(|line| line.start_milliseconds.saturating_add(50))
            .unwrap_or(0);
        let before_next_line = snapped
            .lines
            .get(index + 1)
            .is_none_or(|line| nearest_onset < line.start_milliseconds);
        if nearest_onset >= earliest_allowed && before_next_line {
            snapped.lines[index].start_milliseconds = nearest_onset;
        }
    }
    recompute_inferred_line_endings(&mut snapped.lines);
    snapped
}

pub fn recompute_inferred_line_endings(lines: &mut [SyncedLyricLine]) {
    let starts = lines
        .iter()
        .map(|line| line.start_milliseconds)
        .collect::<Vec<_>>();
    for (index, line) in lines.iter_mut().enumerate() {
        if let Some(next_start) = starts.get(index + 1) {
            line.end_milliseconds = Some(*next_start);
        } else if line
            .end_milliseconds
            .is_some_and(|end| end < line.start_milliseconds)
        {
            line.end_milliseconds = None;
        }
    }
}

pub fn validate_synced_lyrics(
    lyrics: &SyncedLyrics,
    song_duration_milliseconds: Option<u64>,
) -> Vec<LyricValidationIssue> {
    let mut issues = Vec::new();
    if lyrics.lines.is_empty() {
        issues.push(LyricValidationIssue {
            severity: LyricValidationSeverity::Error,
            line_index: None,
            code: "empty-lyrics".to_string(),
            message: "lyric set contains no lines".to_string(),
        });
        return issues;
    }
    let mut previous_timestamp = None;
    for (index, line) in lyrics.lines.iter().enumerate() {
        if line.text.trim().is_empty() {
            issues.push(LyricValidationIssue {
                severity: LyricValidationSeverity::Warning,
                line_index: Some(index),
                code: "blank-line".to_string(),
                message: "line has no lyric text".to_string(),
            });
        }
        if previous_timestamp == Some(line.start_milliseconds) {
            issues.push(LyricValidationIssue {
                severity: LyricValidationSeverity::Warning,
                line_index: Some(index),
                code: "duplicate-timestamp".to_string(),
                message: "line shares a timestamp with the previous line".to_string(),
            });
        }
        if previous_timestamp.is_some_and(|timestamp| line.start_milliseconds < timestamp) {
            issues.push(LyricValidationIssue {
                severity: LyricValidationSeverity::Error,
                line_index: Some(index),
                code: "non-monotonic-timestamp".to_string(),
                message: "line timestamp is earlier than the previous line".to_string(),
            });
        }
        if line
            .end_milliseconds
            .is_some_and(|end| end < line.start_milliseconds)
        {
            issues.push(LyricValidationIssue {
                severity: LyricValidationSeverity::Error,
                line_index: Some(index),
                code: "end-before-start".to_string(),
                message: "line ends before it starts".to_string(),
            });
        }
        if let (Some(end), Some(next)) = (
            line.end_milliseconds,
            lyrics
                .lines
                .get(index + 1)
                .map(|next| next.start_milliseconds),
        ) {
            if end > next {
                issues.push(LyricValidationIssue {
                    severity: LyricValidationSeverity::Warning,
                    line_index: Some(index),
                    code: "overlapping-lines".to_string(),
                    message: "line overlaps the next lyric line".to_string(),
                });
            }
        }
        if let (Some(duration), Some(end)) = (song_duration_milliseconds, line.end_milliseconds) {
            if end > duration {
                issues.push(LyricValidationIssue {
                    severity: LyricValidationSeverity::Warning,
                    line_index: Some(index),
                    code: "timestamp-after-duration".to_string(),
                    message: "line ends after the song duration".to_string(),
                });
            }
        } else if let Some(duration) = song_duration_milliseconds {
            if line.start_milliseconds > duration {
                issues.push(LyricValidationIssue {
                    severity: LyricValidationSeverity::Warning,
                    line_index: Some(index),
                    code: "timestamp-after-duration".to_string(),
                    message: "line starts after the song duration".to_string(),
                });
            }
        }
        previous_timestamp = Some(line.start_milliseconds);
    }
    issues
}

pub fn extract_lrc_payload(input: &str) -> Option<String> {
    let stripped = strip_markdown_code_fence(input);
    if parse_lrc(stripped).is_ok() {
        return Some(stripped.to_string());
    }
    let lines = stripped
        .lines()
        .filter(|line| {
            let line = line.trim_start();
            line.starts_with('[')
                && line
                    .get(1..3)
                    .map(|minutes| minutes.chars().all(|character| character.is_ascii_digit()))
                    .unwrap_or(false)
        })
        .collect::<Vec<_>>();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

fn strip_markdown_code_fence(input: &str) -> &str {
    let trimmed = input.trim();
    if !trimmed.starts_with("```") {
        return trimmed;
    }
    let Some(first_line_end) = trimmed.find('\n') else {
        return trimmed;
    };
    let body = &trimmed[first_line_end + 1..];
    body.strip_suffix("```").map_or(body, str::trim_end).trim()
}

fn infer_line_endings(lines: &mut [SyncedLyricLine]) {
    let starts = lines
        .iter()
        .map(|line| line.start_milliseconds)
        .collect::<Vec<_>>();
    for (index, line) in lines.iter_mut().enumerate() {
        if line.end_milliseconds.is_none() {
            line.end_milliseconds = starts.get(index + 1).copied();
        }
    }
}

fn is_metadata_line(line: &str) -> bool {
    if !line.starts_with('[') {
        return false;
    }
    let Some(closing_index) = line.find(']') else {
        return false;
    };
    let tag = &line[1..closing_index];
    tag.split_once(':')
        .map(|(name, _)| {
            matches!(
                name.to_ascii_lowercase().as_str(),
                "ti" | "ar" | "al" | "by" | "offset" | "re" | "ve" | "au" | "length"
            )
        })
        .unwrap_or(false)
}

fn parse_timestamp_tag(tag: &str) -> Result<u64, LyricParseError> {
    let invalid = || LyricParseError::InvalidTimestamp(tag.to_string());
    let (minutes_text, seconds_text) = tag.split_once(':').ok_or_else(invalid)?;
    if minutes_text.is_empty()
        || !minutes_text
            .chars()
            .all(|character| character.is_ascii_digit())
        || seconds_text.is_empty()
    {
        return Err(invalid());
    }
    let minutes = minutes_text.parse::<u64>().map_err(|_| invalid())?;
    let (whole_seconds_text, fraction_text) = seconds_text
        .split_once('.')
        .map(|(seconds, fraction)| (seconds, Some(fraction)))
        .unwrap_or((seconds_text, None));
    if whole_seconds_text.len() > 2
        || !whole_seconds_text
            .chars()
            .all(|character| character.is_ascii_digit())
        || !fraction_text.is_none_or(|fraction| {
            !fraction.is_empty()
                && fraction.len() <= 3
                && fraction.chars().all(|character| character.is_ascii_digit())
        })
    {
        return Err(invalid());
    }
    let seconds = whole_seconds_text.parse::<u64>().map_err(|_| invalid())?;
    if seconds >= 60 {
        return Err(invalid());
    }
    let fraction_milliseconds = fraction_text
        .map(|fraction| {
            let value = fraction.parse::<u64>().map_err(|_| invalid())?;
            Ok(match fraction.len() {
                1 => value * 100,
                2 => value * 10,
                3 => value,
                _ => 0,
            })
        })
        .transpose()?
        .unwrap_or(0);
    Ok(minutes * 60_000 + seconds * 1000 + fraction_milliseconds)
}
