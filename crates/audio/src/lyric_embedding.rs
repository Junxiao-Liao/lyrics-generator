use anyhow::{bail, Context, Result};
use lofty::config::WriteOptions;
use lofty::file::{AudioFile, TaggedFileExt};
use lofty::id3::v2::{
    BinaryFrame, Frame, FrameId, Id3v2Tag, SyncTextContentType, SynchronizedTextFrame,
    TimestampFormat,
};
use lofty::probe::Probe;
use lofty::tag::{ItemKey, Tag, TagExt, TagType};
use lofty::TextEncoding;
use lyrics_core::output_file_naming::{render_output_file_name, render_output_file_stem};
use lyrics_core::song_metadata::{AudioFileFormat, SongMetadata};
use lyrics_core::song_queue::{AudioEmbeddingTarget, ExportPreferences};
use lyrics_core::synced_lyrics::{format_lrc, SyncedLyrics};
use lyrics_storage::atomic_file::{
    replace_file_atomically, temporary_neighbor_path, write_bytes_atomically,
};
use std::borrow::Cow;
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[derive(Clone, Debug)]
pub struct LyricExportResult {
    pub embedded_audio_path: Option<PathBuf>,
    pub backup_path: Option<PathBuf>,
    pub lrc_path: Option<PathBuf>,
}

pub fn export_song_lyrics(
    source_path: &Path,
    metadata: &SongMetadata,
    lyrics: &SyncedLyrics,
    preferences: &ExportPreferences,
) -> Result<LyricExportResult> {
    preferences
        .validate()
        .map_err(|message| anyhow::anyhow!(message))?;
    if lyrics.lines.is_empty() {
        bail!("cannot export an empty lyric set");
    }
    let backup_path = if preferences.embed_into_audio
        && matches!(
            preferences.audio_embedding_target,
            AudioEmbeddingTarget::EmbedInPlace
        )
        && preferences.create_backup_before_in_place_edit
    {
        Some(create_backup(source_path)?)
    } else {
        None
    };
    let embedded_audio_path = if preferences.embed_into_audio {
        Some(embed_into_audio_target(
            source_path,
            metadata,
            lyrics,
            preferences,
        )?)
    } else {
        None
    };
    let lrc_path = if preferences.write_lrc_files {
        Some(write_lrc_sidecar(
            source_path,
            metadata,
            lyrics,
            preferences,
            embedded_audio_path.as_deref(),
        )?)
    } else {
        None
    };
    Ok(LyricExportResult {
        embedded_audio_path,
        backup_path,
        lrc_path,
    })
}

fn embed_into_audio_target(
    source_path: &Path,
    metadata: &SongMetadata,
    lyrics: &SyncedLyrics,
    preferences: &ExportPreferences,
) -> Result<PathBuf> {
    if !AudioFileFormat::from_path(source_path).supports_tag_embedding() {
        bail!(
            "{} does not support standard embedded lyric tags",
            source_path.display()
        );
    }
    let target_path = embedding_target_path(source_path, metadata, preferences)?;
    let temporary_path = temporary_neighbor_path(&target_path, "lyrics");
    let result = (|| -> Result<PathBuf> {
        std::fs::copy(source_path, &temporary_path).with_context(|| {
            format!(
                "failed to copy {} to staging file {}",
                source_path.display(),
                temporary_path.display()
            )
        })?;
        write_lyrics_to_file(&temporary_path, source_path, lyrics)?;
        crate::audio_integrity::verify_embedding_integrity(source_path, &temporary_path, lyrics)?;
        replace_file_atomically(&temporary_path, &target_path)?;
        Ok(target_path.clone())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary_path);
    }
    result
}

fn write_lrc_sidecar(
    source_path: &Path,
    metadata: &SongMetadata,
    lyrics: &SyncedLyrics,
    preferences: &ExportPreferences,
    embedded_audio_path: Option<&Path>,
) -> Result<PathBuf> {
    let path = if preferences.embed_into_audio {
        embedded_audio_path
            .context("embedded audio path missing for sidecar export")?
            .with_extension("lrc")
    } else if let Some(directory) = &preferences.output_directory {
        std::fs::create_dir_all(directory).with_context(|| {
            format!("failed to create output directory {}", directory.display())
        })?;
        let stem =
            render_output_file_stem(&preferences.output_file_name_pattern, metadata, source_path);
        unique_output_path(directory.join(format!("{stem}.lrc")))
    } else {
        source_path.with_extension("lrc")
    };
    write_bytes_atomically(path.as_path(), format_lrc(lyrics, None).as_bytes())?;
    Ok(path)
}

fn write_lyrics_to_file(
    staged_path: &Path,
    source_path: &Path,
    lyrics: &SyncedLyrics,
) -> Result<()> {
    let mut tagged_file = Probe::open(staged_path)
        .with_context(|| format!("failed to open staged audio {}", staged_path.display()))?
        .guess_file_type()
        .context("failed to detect staged audio file type")?
        .read()
        .context("failed to parse staged audio")?;
    let primary_tag_type = tagged_file.primary_tag_type();
    if tagged_file.primary_tag().is_none() {
        tagged_file.insert_tag(Tag::new(primary_tag_type));
    }
    let embedded_lyrics_text = format_lrc(lyrics, None);
    {
        let tag = tagged_file
            .primary_tag_mut()
            .context("audio file does not expose a primary writable tag")?;
        let plain_lyrics_key = if matches!(primary_tag_type, TagType::Id3v2) {
            ItemKey::UnsyncLyrics
        } else {
            ItemKey::Lyrics
        };
        tag.remove_key(ItemKey::Lyrics);
        tag.remove_key(ItemKey::UnsyncLyrics);
        if !tag.insert_text(plain_lyrics_key, embedded_lyrics_text.clone()) {
            bail!("audio container does not support a plain lyrics tag");
        }
    }
    if matches!(primary_tag_type, TagType::Id3v2) {
        let tag = tagged_file
            .primary_tag()
            .context("missing ID3v2 tag after preparation")?
            .clone();
        let mut id3 = Id3v2Tag::from(tag);
        let synchronized_frame = synchronized_text_frame(lyrics)?;
        let sylt_id = FrameId::Valid(Cow::Borrowed("SYLT"));
        let _ = id3.remove(&sylt_id).collect::<Vec<_>>();
        id3.insert(Frame::Binary(BinaryFrame::new(
            sylt_id,
            synchronized_frame.as_bytes(WriteOptions::default())?,
        )));
        id3.save_to_path(staged_path, WriteOptions::default())
            .with_context(|| {
                format!("failed to write ID3v2 lyrics to {}", staged_path.display())
            })?;
    } else {
        tagged_file
            .save_to_path(staged_path, WriteOptions::default())
            .with_context(|| format!("failed to write lyrics to {}", staged_path.display()))?;
    }
    if AudioFileFormat::from_path(source_path) == AudioFileFormat::Unsupported {
        bail!("unsupported audio container");
    }
    Ok(())
}

fn synchronized_text_frame(lyrics: &SyncedLyrics) -> Result<SynchronizedTextFrame<'static>> {
    let mut lines = lyrics.lines.clone();
    lines.sort_by_key(|line| line.start_milliseconds);
    let content = lines
        .into_iter()
        .map(|line| {
            (
                u32::try_from(line.start_milliseconds).unwrap_or(u32::MAX),
                line.text.trim().to_string(),
            )
        })
        .collect::<Vec<_>>();
    Ok(SynchronizedTextFrame::new(
        TextEncoding::UTF8,
        *b"und",
        TimestampFormat::MS,
        SyncTextContentType::Lyrics,
        None,
        content,
    ))
}

fn embedding_target_path(
    source_path: &Path,
    metadata: &SongMetadata,
    preferences: &ExportPreferences,
) -> Result<PathBuf> {
    match preferences.audio_embedding_target {
        AudioEmbeddingTarget::EmbedInPlace => Ok(source_path.to_path_buf()),
        AudioEmbeddingTarget::WriteCopyToDirectory => {
            let directory = preferences
                .output_directory
                .as_ref()
                .context("no output directory configured")?;
            std::fs::create_dir_all(directory).with_context(|| {
                format!("failed to create output directory {}", directory.display())
            })?;
            if source_path.file_name().is_none() {
                bail!("source path has no file name");
            }
            let file_name = render_output_file_name(
                &preferences.output_file_name_pattern,
                metadata,
                source_path,
            );
            Ok(unique_output_path(directory.join(file_name)))
        }
    }
}

fn unique_output_path(candidate: PathBuf) -> PathBuf {
    if !candidate.exists() {
        return candidate;
    }
    let parent = candidate.parent().map(Path::to_path_buf);
    let stem = candidate
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("embedded");
    let extension = candidate
        .extension()
        .and_then(|extension| extension.to_str());
    for index in 2..=9999 {
        let file_name = match extension {
            Some(extension) => format!("{stem}-{index}.{extension}"),
            None => format!("{stem}-{index}"),
        };
        let next = match &parent {
            Some(parent) => parent.join(file_name),
            None => PathBuf::from(file_name),
        };
        if !next.exists() {
            return next;
        }
    }
    let file_name = match extension {
        Some(extension) => format!("{stem}-{}.{}", Uuid::new_v4(), extension),
        None => format!("{stem}-{}", Uuid::new_v4()),
    };
    match &parent {
        Some(parent) => parent.join(file_name),
        None => PathBuf::from(file_name),
    }
}

fn create_backup(source_path: &Path) -> Result<PathBuf> {
    let file_name = source_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("audio");
    let mut backup_path = source_path.with_file_name(format!("{file_name}.bak"));
    if backup_path.exists() {
        backup_path = source_path.with_file_name(format!("{file_name}.{}.bak", Uuid::new_v4()));
    }
    std::fs::copy(source_path, &backup_path).with_context(|| {
        format!(
            "failed to create backup {} from {}",
            backup_path.display(),
            source_path.display()
        )
    })?;
    Ok(backup_path)
}
