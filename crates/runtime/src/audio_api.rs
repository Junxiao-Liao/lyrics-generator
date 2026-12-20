use crate::api_keys::ResolvedApiKey;
use crate::prompts::ChunkWindowContext;
use crate::{audio_chat, gemini, transcription_api};
use anyhow::{bail, Result};
use lyrics_audio::audio_preparation::PreparedAudio;
use lyrics_core::api_provider::{ApiProviderProfile, AudioApiProtocol};
use lyrics_core::refinement::LyricRefinementTurn;
use lyrics_core::song_metadata::SongMetadata;
use lyrics_core::song_queue::{
    AudioActivityProfile, GenerationTranscriptBlockKind, SongGenerationHints,
};
use lyrics_core::synced_lyrics::SyncedLyrics;
use std::sync::atomic::AtomicBool;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamEvent<'a> {
    TranscriptChunk {
        clip_index: Option<usize>,
        kind: GenerationTranscriptBlockKind,
        reasoning_summary: bool,
        text: &'a str,
    },
    PartialLyricsDelta(&'a str),
    PartialLyricsSnapshot(&'a str),
    FinishReason(&'a str),
    ChunkProgress {
        completed_chunks: usize,
        total_chunks: usize,
    },
}

#[derive(Clone, Copy, Default)]
pub struct TranscriptionContext<'a> {
    pub generation_hints: Option<&'a SongGenerationHints>,
    pub metadata: Option<&'a SongMetadata>,
    pub audio_activity: Option<&'a AudioActivityProfile>,
    pub chunk_window: Option<&'a ChunkWindowContext>,
}

#[derive(Debug)]
pub struct NoTimestampedLyrics;

impl std::fmt::Display for NoTimestampedLyrics {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("model response did not contain timestamped LRC lines")
    }
}

impl std::error::Error for NoTimestampedLyrics {}

pub type StreamEventHandler<'a> = dyn FnMut(StreamEvent<'_>) + Send + 'a;

pub struct LyricRefinementRequest<'a> {
    pub prepared_audio: &'a PreparedAudio,
    pub current_lyrics: &'a SyncedLyrics,
    pub critique: &'a str,
    pub refinement_history: &'a [LyricRefinementTurn],
    pub generation_hints: Option<&'a SongGenerationHints>,
    pub metadata: Option<&'a SongMetadata>,
}

pub fn transcribe_audio<'stream>(
    profile: &ApiProviderProfile,
    api_key: Option<&ResolvedApiKey>,
    prepared_audio: &PreparedAudio,
    generation_hints: Option<&SongGenerationHints>,
    metadata: Option<&SongMetadata>,
    cancellation: Option<&AtomicBool>,
    on_event: Option<&'stream mut StreamEventHandler<'stream>>,
) -> Result<SyncedLyrics> {
    transcribe_audio_with_context(
        profile,
        api_key,
        prepared_audio,
        TranscriptionContext {
            generation_hints,
            metadata,
            ..TranscriptionContext::default()
        },
        cancellation,
        on_event,
    )
}

pub fn transcribe_audio_with_context<'stream>(
    profile: &ApiProviderProfile,
    api_key: Option<&ResolvedApiKey>,
    prepared_audio: &PreparedAudio,
    transcription_context: TranscriptionContext<'_>,
    cancellation: Option<&AtomicBool>,
    on_event: Option<&'stream mut StreamEventHandler<'stream>>,
) -> Result<SyncedLyrics> {
    match profile.protocol {
        AudioApiProtocol::OpenAiCompatibleChatAudio => audio_chat::transcribe_with_audio_chat(
            profile,
            api_key,
            prepared_audio,
            transcription_context,
            cancellation,
            on_event,
        ),
        AudioApiProtocol::GoogleGeminiNative => gemini::transcribe_with_gemini(
            profile,
            api_key,
            prepared_audio,
            transcription_context,
            cancellation,
            on_event,
        ),
        AudioApiProtocol::OpenAiCompatibleTranscription => {
            transcription_api::transcribe_with_transcription_api(
                profile,
                api_key,
                prepared_audio,
                transcription_context,
                cancellation,
                on_event,
            )
        }
    }
}

pub fn refine_audio_lyrics<'stream>(
    profile: &ApiProviderProfile,
    api_key: Option<&ResolvedApiKey>,
    request: LyricRefinementRequest<'_>,
    cancellation: Option<&AtomicBool>,
    on_event: Option<&'stream mut StreamEventHandler<'stream>>,
) -> Result<SyncedLyrics> {
    match profile.protocol {
        AudioApiProtocol::OpenAiCompatibleChatAudio => {
            audio_chat::refine_with_audio_chat(profile, api_key, request, cancellation, on_event)
        }
        AudioApiProtocol::GoogleGeminiNative => {
            gemini::refine_with_gemini(profile, api_key, request, cancellation, on_event)
        }
        AudioApiProtocol::OpenAiCompatibleTranscription => {
            bail!("single-shot transcription models do not support follow-up refinement")
        }
    }
}
