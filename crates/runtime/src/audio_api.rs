use crate::api_keys::ResolvedApiKey;
use crate::{audio_chat, gemini, transcription_api};
use anyhow::{bail, Result};
use lyrics_audio::audio_preparation::PreparedAudio;
use lyrics_core::api_provider::{ApiProviderProfile, AudioApiProtocol};
use lyrics_core::refinement::LyricRefinementTurn;
use lyrics_core::synced_lyrics::SyncedLyrics;
use std::sync::atomic::AtomicBool;

pub fn transcribe_audio(
    profile: &ApiProviderProfile,
    api_key: Option<&ResolvedApiKey>,
    prepared_audio: &PreparedAudio,
    cancellation: Option<&AtomicBool>,
) -> Result<SyncedLyrics> {
    match profile.protocol {
        AudioApiProtocol::OpenAiCompatibleChatAudio => {
            audio_chat::transcribe_with_audio_chat(profile, api_key, prepared_audio, cancellation)
        }
        AudioApiProtocol::GoogleGeminiNative => {
            gemini::transcribe_with_gemini(profile, api_key, prepared_audio, cancellation)
        }
        AudioApiProtocol::OpenAiCompatibleTranscription => {
            transcription_api::transcribe_with_transcription_api(
                profile,
                api_key,
                prepared_audio,
                cancellation,
            )
        }
    }
}

pub fn refine_audio_lyrics(
    profile: &ApiProviderProfile,
    api_key: Option<&ResolvedApiKey>,
    prepared_audio: &PreparedAudio,
    current_lyrics: &SyncedLyrics,
    critique: &str,
    refinement_history: &[LyricRefinementTurn],
    cancellation: Option<&AtomicBool>,
) -> Result<SyncedLyrics> {
    match profile.protocol {
        AudioApiProtocol::OpenAiCompatibleChatAudio => audio_chat::refine_with_audio_chat(
            profile,
            api_key,
            prepared_audio,
            current_lyrics,
            critique,
            refinement_history,
            cancellation,
        ),
        AudioApiProtocol::GoogleGeminiNative => gemini::refine_with_gemini(
            profile,
            api_key,
            prepared_audio,
            current_lyrics,
            critique,
            refinement_history,
            cancellation,
        ),
        AudioApiProtocol::OpenAiCompatibleTranscription => {
            bail!("single-shot transcription models do not support follow-up refinement")
        }
    }
}
