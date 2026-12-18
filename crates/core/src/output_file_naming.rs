use crate::song_metadata::SongMetadata;
use std::path::Path;

pub const DEFAULT_OUTPUT_FILE_NAME_PATTERN: &str = "{filename}";
const MAX_OUTPUT_FILE_STEM_CHARS: usize = 120;
const MAX_OUTPUT_FILE_PATTERN_CHARS: usize = 180;

#[derive(Debug, Clone, PartialEq, Eq)]
enum OutputFileNamePart {
    Literal(String),
    Filename,
    Title,
    Artist,
    Album,
}

pub fn output_file_name_pattern_is_valid(pattern: &str) -> bool {
    parse_output_file_name_pattern(pattern).is_some()
}

pub fn render_output_file_name(
    pattern: &str,
    metadata: &SongMetadata,
    source_path: &Path,
) -> String {
    let stem = render_output_file_stem(pattern, metadata, source_path);
    source_path
        .extension()
        .and_then(|extension| extension.to_str())
        .filter(|extension| !extension.trim().is_empty())
        .map(|extension| format!("{stem}.{extension}"))
        .unwrap_or(stem)
}

pub fn render_output_file_stem(
    pattern: &str,
    metadata: &SongMetadata,
    source_path: &Path,
) -> String {
    let source_stem = source_path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("audio");
    let parts = parse_output_file_name_pattern(pattern)
        .or_else(|| parse_output_file_name_pattern(DEFAULT_OUTPUT_FILE_NAME_PATTERN))
        .unwrap_or_else(|| vec![OutputFileNamePart::Filename]);
    let rendered = parts
        .iter()
        .map(|part| match part {
            OutputFileNamePart::Literal(literal) => literal.clone(),
            OutputFileNamePart::Filename => source_stem.to_string(),
            OutputFileNamePart::Title => metadata
                .title
                .as_deref()
                .filter(|title| !title.trim().is_empty())
                .unwrap_or(source_stem)
                .to_string(),
            OutputFileNamePart::Artist => metadata
                .artist
                .as_deref()
                .filter(|artist| !artist.trim().is_empty())
                .unwrap_or("unknown-artist")
                .to_string(),
            OutputFileNamePart::Album => metadata
                .album
                .as_deref()
                .filter(|album| !album.trim().is_empty())
                .unwrap_or("unknown-album")
                .to_string(),
        })
        .collect::<String>();
    sanitize_output_file_stem(&rendered, source_stem)
}

fn parse_output_file_name_pattern(pattern: &str) -> Option<Vec<OutputFileNamePart>> {
    let pattern = pattern.trim();
    if pattern.is_empty() || pattern.chars().count() > MAX_OUTPUT_FILE_PATTERN_CHARS {
        return None;
    }
    let mut parts = Vec::new();
    let mut literal = String::new();
    let mut characters = pattern.chars();
    while let Some(character) = characters.next() {
        match character {
            '{' => {
                let mut placeholder = String::new();
                let mut closed = false;
                for inner in characters.by_ref() {
                    if inner == '}' {
                        closed = true;
                        break;
                    }
                    placeholder.push(inner);
                }
                if !closed {
                    return None;
                }
                let part = match placeholder.as_str() {
                    "filename" => OutputFileNamePart::Filename,
                    "title" => OutputFileNamePart::Title,
                    "artist" => OutputFileNamePart::Artist,
                    "album" => OutputFileNamePart::Album,
                    _ => return None,
                };
                if !literal.is_empty() {
                    parts.push(OutputFileNamePart::Literal(std::mem::take(&mut literal)));
                }
                parts.push(part);
            }
            '}' => return None,
            character if output_file_name_character_is_forbidden(character) => return None,
            character => literal.push(character),
        }
    }
    if !literal.is_empty() {
        parts.push(OutputFileNamePart::Literal(literal));
    }
    (!parts.is_empty()).then_some(parts)
}

fn sanitize_output_file_stem(rendered: &str, fallback: &str) -> String {
    let sanitized = rendered
        .chars()
        .map(|character| {
            if output_file_name_character_is_forbidden(character) {
                '-'
            } else {
                character
            }
        })
        .collect::<String>();
    let trimmed =
        sanitized.trim_matches(|character: char| character.is_whitespace() || character == '.');
    let fallback_trimmed =
        fallback.trim_matches(|character: char| character.is_whitespace() || character == '.');
    let shortened = if trimmed.is_empty() {
        fallback_trimmed
    } else {
        trimmed
    }
    .chars()
    .take(MAX_OUTPUT_FILE_STEM_CHARS)
    .collect::<String>();
    let shortened = shortened
        .trim_end_matches(|character: char| character.is_whitespace() || character == '.')
        .to_string();
    let stem = if shortened.is_empty() {
        "audio".to_string()
    } else {
        shortened
    };
    if windows_device_file_stem_is_reserved(&stem) {
        format!("_{stem}")
    } else {
        stem
    }
}

fn output_file_name_character_is_forbidden(character: char) -> bool {
    character.is_control()
        || matches!(
            character,
            '/' | '\\' | '<' | '>' | ':' | '"' | '|' | '?' | '*'
        )
}

fn windows_device_file_stem_is_reserved(stem: &str) -> bool {
    let uppercase = stem.to_ascii_uppercase();
    let base = uppercase.split('.').next().unwrap_or(&uppercase);
    matches!(
        base,
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}
