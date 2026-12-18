use anyhow::{Context, Result};
use lofty::config::ParsingMode;
use lofty::file::{AudioFile, FileType, TaggedFileExt};
use lofty::id3::v2::{Frame, Id3v2Tag, SynchronizedTextFrame};
use lofty::probe::Probe;
use lofty::tag::{ItemKey, Tag};
use lyrics_core::song_metadata::{AudioFileFormat, SongMetadata};
use lyrics_core::synced_lyrics::format_lrc_timestamp;
use std::path::Path;

#[derive(Clone, Debug)]
pub struct AudioInspection {
    pub metadata: SongMetadata,
    pub sample_rate_hz: Option<u32>,
    pub existing_embedded_lyrics: Option<String>,
}

pub fn inspect_audio(path: &Path) -> Result<AudioInspection> {
    let tagged_file = Probe::open(path)
        .with_context(|| format!("failed to open {}", path.display()))?
        .guess_file_type()
        .context("failed to detect audio file type")?
        .read()
        .with_context(|| format!("failed to inspect audio metadata in {}", path.display()))?;
    let sample_rate_hz = tagged_file.properties().sample_rate();
    let metadata = SongMetadata {
        format: map_file_type(tagged_file.file_type()),
        duration_milliseconds: Some(tagged_file.properties().duration().as_millis() as u64),
        title: tag_string(tagged_file.tags(), ItemKey::TrackTitle),
        artist: tag_string(tagged_file.tags(), ItemKey::TrackArtist),
        album: tag_string(tagged_file.tags(), ItemKey::AlbumTitle),
    };
    let existing_embedded_lyrics = tagged_file
        .tags()
        .iter()
        .find_map(read_synchronized_id3_lyrics)
        .or_else(|| {
            tagged_file.tags().iter().find_map(|tag| {
                tag.get_string(ItemKey::Lyrics)
                    .or_else(|| tag.get_string(ItemKey::UnsyncLyrics))
                    .map(ToOwned::to_owned)
            })
        });
    Ok(AudioInspection {
        metadata,
        sample_rate_hz,
        existing_embedded_lyrics,
    })
}

pub fn map_file_type(file_type: FileType) -> AudioFileFormat {
    match file_type {
        FileType::Mpeg => AudioFileFormat::Mp3,
        FileType::Flac => AudioFileFormat::Flac,
        FileType::Vorbis => AudioFileFormat::OggVorbis,
        FileType::Opus => AudioFileFormat::Opus,
        FileType::Mp4 => AudioFileFormat::Mp4Aac,
        FileType::Wav => AudioFileFormat::Wav,
        FileType::Aiff => AudioFileFormat::Aiff,
        _ => AudioFileFormat::Unsupported,
    }
}

fn tag_string(tags: &[Tag], key: ItemKey) -> Option<String> {
    tags.iter()
        .find_map(|tag| tag.get_string(key))
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
}

fn read_synchronized_id3_lyrics(tag: &Tag) -> Option<String> {
    if tag.tag_type() != lofty::tag::TagType::Id3v2 {
        return None;
    }
    let id3 = Id3v2Tag::from(tag.clone());
    let mut synchronized_lines = Vec::new();
    for frame in &id3 {
        if let Frame::Binary(binary) = frame {
            if binary.id().as_str() != "SYLT" {
                continue;
            }
            if let Ok(synchronized) =
                SynchronizedTextFrame::parse(&binary.data, ParsingMode::BestAttempt, binary.flags())
            {
                synchronized_lines.extend(synchronized.content);
            }
        }
    }
    if synchronized_lines.is_empty() {
        return None;
    }
    synchronized_lines.sort_by_key(|(timestamp, _)| *timestamp);
    let mut seen = std::collections::HashSet::new();
    let text = synchronized_lines
        .into_iter()
        .filter(|(timestamp, line)| seen.insert((*timestamp, line.clone())))
        .map(|(timestamp, line)| format!("{}{}", format_lrc_timestamp(u64::from(timestamp)), line))
        .collect::<Vec<_>>()
        .join("\n");
    (!text.trim().is_empty()).then_some(text)
}
