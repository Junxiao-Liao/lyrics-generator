use crate::api_keys::ResolvedApiKey;
use crate::{audio_chat, gemini, transcription_api};
use anyhow::{bail, Result};
use lyrics_audio::audio_preparation::PreparedAudio;
use lyrics_core::api_provider::{ApiProviderProfile, AudioApiProtocol};
use lyrics_core::refinement::LyricRefinementTurn;
use lyrics_core::synced_lyrics::SyncedLyrics;
use std::sync::atomic::AtomicBool;

pub type StreamChunkHandler<'a> = dyn FnMut(&str) + Send + 'a;

pub struct LyricRefinementRequest<'a> {
    pub prepared_audio: &'a PreparedAudio,
    pub current_lyrics: &'a SyncedLyrics,
    pub critique: &'a str,
    pub refinement_history: &'a [LyricRefinementTurn],
}

pub fn transcribe_audio<'stream>(
    profile: &ApiProviderProfile,
    api_key: Option<&ResolvedApiKey>,
    prepared_audio: &PreparedAudio,
    cancellation: Option<&AtomicBool>,
    on_chunk: Option<&'stream mut StreamChunkHandler<'stream>>,
) -> Result<SyncedLyrics> {
    match profile.protocol {
        AudioApiProtocol::OpenAiCompatibleChatAudio => audio_chat::transcribe_with_audio_chat(
            profile,
            api_key,
            prepared_audio,
            cancellation,
            on_chunk,
        ),
        AudioApiProtocol::GoogleGeminiNative => {
            gemini::transcribe_with_gemini(profile, api_key, prepared_audio, cancellation, on_chunk)
        }
        AudioApiProtocol::OpenAiCompatibleTranscription => {
            transcription_api::transcribe_with_transcription_api(
                profile,
                api_key,
                prepared_audio,
                cancellation,
                on_chunk,
            )
        }
    }
}

pub fn refine_audio_lyrics<'stream>(
    profile: &ApiProviderProfile,
    api_key: Option<&ResolvedApiKey>,
    request: LyricRefinementRequest<'_>,
    cancellation: Option<&AtomicBool>,
    on_chunk: Option<&'stream mut StreamChunkHandler<'stream>>,
) -> Result<SyncedLyrics> {
    match profile.protocol {
        AudioApiProtocol::OpenAiCompatibleChatAudio => {
            audio_chat::refine_with_audio_chat(profile, api_key, request, cancellation, on_chunk)
        }
        AudioApiProtocol::GoogleGeminiNative => {
            gemini::refine_with_gemini(profile, api_key, request, cancellation, on_chunk)
        }
        AudioApiProtocol::OpenAiCompatibleTranscription => {
            bail!("single-shot transcription models do not support follow-up refinement")
        }
    }
}
