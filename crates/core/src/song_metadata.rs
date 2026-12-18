use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioFileFormat {
    Mp3,
    Flac,
    OggVorbis,
    Opus,
    Mp4Aac,
    Wav,
    Aiff,
    Unsupported,
}

impl AudioFileFormat {
    pub fn from_path(path: &Path) -> Self {
        match path
            .extension()
            .and_then(|extension| extension.to_str())
            .map(|extension| extension.to_ascii_lowercase())
            .as_deref()
        {
            Some("mp3") => Self::Mp3,
            Some("flac") => Self::Flac,
            Some("ogg") => Self::OggVorbis,
            Some("opus") => Self::Opus,
            Some("m4a") | Some("mp4") => Self::Mp4Aac,
            Some("wav") => Self::Wav,
            Some("aiff") | Some("aif") => Self::Aiff,
            _ => Self::Unsupported,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Mp3 => "MP3",
            Self::Flac => "FLAC",
            Self::OggVorbis => "OGG",
            Self::Opus => "OPUS",
            Self::Mp4Aac => "M4A",
            Self::Wav => "WAV",
            Self::Aiff => "AIFF",
            Self::Unsupported => "Unsupported",
        }
    }

    pub fn supports_tag_embedding(self) -> bool {
        !matches!(self, Self::Unsupported)
    }
}

pub fn is_supported_audio_path(path: &Path) -> bool {
    !matches!(
        AudioFileFormat::from_path(path),
        AudioFileFormat::Unsupported
    )
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SongMetadata {
    pub format: AudioFileFormat,
    pub duration_milliseconds: Option<u64>,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
}

impl SongMetadata {
    pub fn unknown_for_path(path: &Path) -> Self {
        Self {
            format: AudioFileFormat::from_path(path),
            duration_milliseconds: None,
            title: path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .map(ToOwned::to_owned),
            artist: None,
            album: None,
        }
    }
}
