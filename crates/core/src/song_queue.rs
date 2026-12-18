use crate::output_file_naming::DEFAULT_OUTPUT_FILE_NAME_PATTERN;
use crate::refinement::LyricRefinementTurn;
use crate::song_metadata::SongMetadata;
use crate::synced_lyrics::{parse_lrc, SyncedLyrics};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EmbeddingOutputMode {
    EmbedInPlace,
    WriteCopyToDirectory,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EmbeddingPreferences {
    pub output_mode: EmbeddingOutputMode,
    pub create_backup_before_in_place_edit: bool,
    pub output_directory: Option<PathBuf>,
    pub output_file_name_pattern: String,
    pub also_write_lrc_sidecar: bool,
}

impl Default for EmbeddingPreferences {
    fn default() -> Self {
        Self {
            output_mode: EmbeddingOutputMode::EmbedInPlace,
            create_backup_before_in_place_edit: true,
            output_directory: None,
            output_file_name_pattern: DEFAULT_OUTPUT_FILE_NAME_PATTERN.to_string(),
            also_write_lrc_sidecar: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SongQueueStatus {
    Queued,
    PreparingAudio,
    GeneratingLyrics,
    RefiningLyrics,
    ReadyForReview,
    Embedding,
    Embedded,
    Failed(String),
    Cancelled,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SongQueueItem {
    pub id: Uuid,
    pub source_path: PathBuf,
    pub file_name: String,
    pub metadata: SongMetadata,
    pub existing_embedded_lyrics: Option<String>,
    pub status: SongQueueStatus,
    pub progress_fraction: f32,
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
            progress_fraction: 0.0,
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
