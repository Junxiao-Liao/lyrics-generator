use crate::output_file_naming::{
    output_file_name_pattern_is_valid, DEFAULT_OUTPUT_FILE_NAME_PATTERN,
};
use crate::refinement::LyricRefinementTurn;
use crate::song_metadata::SongMetadata;
use crate::synced_lyrics::{parse_lrc, SyncedLyrics};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioEmbeddingTarget {
    EmbedInPlace,
    WriteCopyToDirectory,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExportPreferences {
    pub embed_into_audio: bool,
    pub audio_embedding_target: AudioEmbeddingTarget,
    pub create_backup_before_in_place_edit: bool,
    pub write_lrc_files: bool,
    pub output_directory: Option<PathBuf>,
    pub output_file_name_pattern: String,
}

impl Default for ExportPreferences {
    fn default() -> Self {
        Self {
            embed_into_audio: true,
            audio_embedding_target: AudioEmbeddingTarget::EmbedInPlace,
            create_backup_before_in_place_edit: true,
            write_lrc_files: true,
            output_directory: None,
            output_file_name_pattern: DEFAULT_OUTPUT_FILE_NAME_PATTERN.to_string(),
        }
    }
}

impl ExportPreferences {
    pub fn validate(&self) -> Result<(), String> {
        if !self.embed_into_audio && !self.write_lrc_files {
            return Err("select at least one export target".to_string());
        }
        if self.embed_into_audio
            && matches!(
                self.audio_embedding_target,
                AudioEmbeddingTarget::WriteCopyToDirectory
            )
            && self.output_directory.is_none()
        {
            return Err("choose an output directory for embedded copies".to_string());
        }
        if !output_file_name_pattern_is_valid(&self.output_file_name_pattern) {
            return Err("output file naming pattern is invalid".to_string());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SongQueueStatus {
    Queued,
    PreparingAudio,
    WaitingForModel,
    StreamingLyrics,
    RefiningLyrics,
    ReadyForReview,
    Exporting,
    Exported,
    Failed(String),
    Cancelled,
}

impl SongQueueStatus {
    pub fn is_active(&self) -> bool {
        matches!(
            self,
            Self::Queued
                | Self::PreparingAudio
                | Self::WaitingForModel
                | Self::StreamingLyrics
                | Self::RefiningLyrics
                | Self::Exporting
        )
    }

    pub fn is_generation_active(&self) -> bool {
        matches!(
            self,
            Self::Queued | Self::PreparingAudio | Self::WaitingForModel | Self::StreamingLyrics
        )
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SongQueueItem {
    pub id: Uuid,
    pub source_path: PathBuf,
    pub file_name: String,
    pub metadata: SongMetadata,
    pub existing_embedded_lyrics: Option<String>,
    pub status: SongQueueStatus,
    pub streamed_output: String,
    pub generated_lyrics: Option<SyncedLyrics>,
    pub undo_history: Vec<SyncedLyrics>,
    pub redo_history: Vec<SyncedLyrics>,
    pub refinement_history: Vec<LyricRefinementTurn>,
    pub last_embedded_path: Option<PathBuf>,
    pub last_lrc_path: Option<PathBuf>,
}

impl SongQueueItem {
    pub fn new(source_path: PathBuf, metadata: SongMetadata) -> Self {
        Self {
            id: Uuid::new_v4(),
            file_name: source_path
                .file_name()
                .and_then(|name| name.to_str())
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| source_path.display().to_string()),
            source_path,
            metadata,
            existing_embedded_lyrics: None,
            status: SongQueueStatus::Queued,
            streamed_output: String::new(),
            generated_lyrics: None,
            undo_history: Vec::new(),
            redo_history: Vec::new(),
            refinement_history: Vec::new(),
            last_embedded_path: None,
            last_lrc_path: None,
        }
    }

    pub fn editable_lyrics(&self) -> Option<SyncedLyrics> {
        self.generated_lyrics.clone().or_else(|| {
            self.existing_embedded_lyrics
                .as_deref()
                .and_then(|text| parse_lrc(text).ok())
        })
    }

    pub fn replace_lyrics_with_undo(&mut self, lyrics: SyncedLyrics) {
        if let Some(existing) = self.editable_lyrics() {
            self.undo_history.push(existing);
            self.redo_history.clear();
        }
        self.generated_lyrics = Some(lyrics);
    }

    pub fn apply_refined_lyrics(&mut self, lyrics: SyncedLyrics, assistant_message: String) {
        self.replace_lyrics_with_undo(lyrics);
        self.status = SongQueueStatus::ReadyForReview;
        self.refinement_history.push(LyricRefinementTurn {
            role: crate::refinement::RefinementRole::Assistant,
            message: assistant_message,
        });
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchSummary {
    pub succeeded: usize,
    pub failed: usize,
    pub cancelled: usize,
}
