use crate::api_provider::AudioApiProtocol;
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
    Thinking,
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
                | Self::Thinking
                | Self::StreamingLyrics
                | Self::RefiningLyrics
                | Self::Exporting
        )
    }

    pub fn is_generation_active(&self) -> bool {
        matches!(
            self,
            Self::Queued
                | Self::PreparingAudio
                | Self::WaitingForModel
                | Self::Thinking
                | Self::StreamingLyrics
        )
    }

    pub fn is_actively_generating(&self) -> bool {
        matches!(
            self,
            Self::PreparingAudio | Self::WaitingForModel | Self::Thinking | Self::StreamingLyrics
        )
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LanguageScriptHint {
    #[default]
    AutoDetect,
    SimplifiedChinese,
    TraditionalChinese,
    CantoneseSimplified,
    CantoneseTraditional,
    English,
    Japanese,
    Korean,
    Spanish,
    French,
    German,
    Italian,
    Portuguese,
    Russian,
    Thai,
    Vietnamese,
    Indonesian,
}

impl LanguageScriptHint {
    pub const ALL: &'static [Self] = &[
        Self::AutoDetect,
        Self::SimplifiedChinese,
        Self::TraditionalChinese,
        Self::CantoneseSimplified,
        Self::CantoneseTraditional,
        Self::English,
        Self::Japanese,
        Self::Korean,
        Self::Spanish,
        Self::French,
        Self::German,
        Self::Italian,
        Self::Portuguese,
        Self::Russian,
        Self::Thai,
        Self::Vietnamese,
        Self::Indonesian,
    ];

    pub fn is_explicit(self) -> bool {
        !matches!(self, Self::AutoDetect)
    }

    pub fn localization_key(self) -> &'static str {
        match self {
            Self::AutoDetect => "language-preset-auto",
            Self::SimplifiedChinese => "language-preset-zh-hans",
            Self::TraditionalChinese => "language-preset-zh-hant",
            Self::CantoneseSimplified => "language-preset-yue-hans",
            Self::CantoneseTraditional => "language-preset-yue-hant",
            Self::English => "language-preset-en",
            Self::Japanese => "language-preset-ja",
            Self::Korean => "language-preset-ko",
            Self::Spanish => "language-preset-es",
            Self::French => "language-preset-fr",
            Self::German => "language-preset-de",
            Self::Italian => "language-preset-it",
            Self::Portuguese => "language-preset-pt",
            Self::Russian => "language-preset-ru",
            Self::Thai => "language-preset-th",
            Self::Vietnamese => "language-preset-vi",
            Self::Indonesian => "language-preset-id",
        }
    }

    pub fn iso_639_1_code(self) -> Option<&'static str> {
        match self {
            Self::AutoDetect => None,
            Self::SimplifiedChinese
            | Self::TraditionalChinese
            | Self::CantoneseSimplified
            | Self::CantoneseTraditional => Some("zh"),
            Self::English => Some("en"),
            Self::Japanese => Some("ja"),
            Self::Korean => Some("ko"),
            Self::Spanish => Some("es"),
            Self::French => Some("fr"),
            Self::German => Some("de"),
            Self::Italian => Some("it"),
            Self::Portuguese => Some("pt"),
            Self::Russian => Some("ru"),
            Self::Thai => Some("th"),
            Self::Vietnamese => Some("vi"),
            Self::Indonesian => Some("id"),
        }
    }

    pub fn output_requirement_instruction(self) -> Option<&'static str> {
        match self {
            Self::AutoDetect => None,
            Self::SimplifiedChinese => Some("Write all Chinese lyrics strictly in Simplified Chinese characters (zh-Hans, 简体中文). Do not output Traditional Chinese characters."),
            Self::TraditionalChinese => Some("Write all Chinese lyrics strictly in Traditional Chinese characters (zh-Hant, 繁體中文). Do not output Simplified Chinese characters."),
            Self::CantoneseSimplified => Some("Transcribe Cantonese vocals in natural Cantonese wording using Simplified Chinese characters (zh-Hans, 简体中文). Do not output Traditional Chinese characters."),
            Self::CantoneseTraditional => Some("Transcribe Cantonese vocals in natural Cantonese wording using Traditional Chinese characters (zh-Hant, 繁體中文). Do not output Simplified Chinese characters."),
            Self::English => Some("Write all English lyrics in English using the Latin script. Do not translate English vocals into another language."),
            Self::Japanese => Some("Write all Japanese lyrics in natural Japanese using the appropriate native mixture of kanji, hiragana, and katakana. Do not translate Japanese vocals into another language."),
            Self::Korean => Some("Write all Korean lyrics in natural Korean using Hangul. Do not translate Korean vocals into another language."),
            Self::Spanish => Some("Write all Spanish lyrics in Spanish using the Latin script. Do not translate Spanish vocals into another language."),
            Self::French => Some("Write all French lyrics in French using the Latin script. Do not translate French vocals into another language."),
            Self::German => Some("Write all German lyrics in German using the Latin script. Do not translate German vocals into another language."),
            Self::Italian => Some("Write all Italian lyrics in Italian using the Latin script. Do not translate Italian vocals into another language."),
            Self::Portuguese => Some("Write all Portuguese lyrics in Portuguese using the Latin script. Do not translate Portuguese vocals into another language."),
            Self::Russian => Some("Write all Russian lyrics in Russian using the Cyrillic script. Do not translate Russian vocals into another language."),
            Self::Thai => Some("Write all Thai lyrics in Thai using the Thai script. Do not translate Thai vocals into another language."),
            Self::Vietnamese => Some("Write all Vietnamese lyrics in Vietnamese using the Vietnamese Latin script. Do not translate Vietnamese vocals into another language."),
            Self::Indonesian => Some("Write all Indonesian lyrics in Indonesian using the Latin script. Do not translate Indonesian vocals into another language."),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TimestampAlignmentMode {
    #[default]
    Auto,
    SinglePass,
    ChunkedWindows,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioActivityRegion {
    pub start_milliseconds: u64,
    pub end_milliseconds: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioActivityProfile {
    pub duration_milliseconds: u64,
    pub active_regions: Vec<AudioActivityRegion>,
    pub onset_milliseconds: Vec<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SongGenerationHints {
    pub language_hint: LanguageScriptHint,
    pub include_track_metadata: bool,
    pub reference_lyrics: Option<String>,
    pub timestamp_alignment_mode: TimestampAlignmentMode,
    pub snap_timestamps_to_onsets: bool,
}

impl SongGenerationHints {
    pub fn has_any_hint(&self) -> bool {
        self.language_hint.is_explicit()
            || self.include_track_metadata
            || self
                .reference_lyrics
                .as_deref()
                .is_some_and(|text| !text.trim().is_empty())
            || self.timestamp_alignment_mode != TimestampAlignmentMode::Auto
            || self.snap_timestamps_to_onsets
    }
}

pub fn resolve_use_chunked_windows(
    mode: TimestampAlignmentMode,
    protocol: AudioApiProtocol,
    duration_milliseconds: u64,
) -> bool {
    if matches!(protocol, AudioApiProtocol::OpenAiCompatibleTranscription) {
        return false;
    }
    match mode {
        TimestampAlignmentMode::SinglePass => false,
        TimestampAlignmentMode::ChunkedWindows => duration_milliseconds > 60_000,
        TimestampAlignmentMode::Auto => duration_milliseconds > 90_000,
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GenerationDiagnostics {
    pub prepared_format: String,
    pub prepared_size_bytes: usize,
    pub prepared_sample_rate_hz: Option<u32>,
    pub passed_through_original: bool,
    pub finish_reason: Option<String>,
    pub completed_chunks: Option<usize>,
    pub total_chunks: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GenerationTranscriptBlockKind {
    ProviderReasoning,
    ProviderAnswer,
    FormattedTranscriptionFallback,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GenerationTranscriptBlock {
    pub clip_index: Option<usize>,
    pub kind: GenerationTranscriptBlockKind,
    pub reasoning_summary: bool,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SongQueueItem {
    pub id: Uuid,
    pub source_path: PathBuf,
    pub file_name: String,
    pub metadata: SongMetadata,
    pub existing_embedded_lyrics: Option<String>,
    pub status: SongQueueStatus,
    pub partial_streamed_lyrics: String,
    pub refinement_streamed_output: String,
    pub generation_hints: SongGenerationHints,
    pub generation_diagnostics: Option<GenerationDiagnostics>,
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
            partial_streamed_lyrics: String::new(),
            refinement_streamed_output: String::new(),
            generation_hints: SongGenerationHints::default(),
            generation_diagnostics: None,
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
