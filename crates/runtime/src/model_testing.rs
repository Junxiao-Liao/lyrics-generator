use crate::api_keys::ResolvedApiKey;
use crate::audio_api::transcribe_audio;
use anyhow::Result;
use lyrics_audio::audio_preparation::prepared_test_tone;
use lyrics_core::api_provider::ApiProviderProfile;
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct ConnectionTestResult {
    pub latency: Duration,
    pub detail: ConnectionTestDetail,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectionTestDetail {
    ReturnedTimestampedLyrics,
    SilentProbeReturnedNoLyrics,
}

pub fn test_audio_model_connection(
    profile: &ApiProviderProfile,
    api_key: Option<&ResolvedApiKey>,
) -> Result<ConnectionTestResult> {
    let prepared_audio = prepared_test_tone();
    let started = Instant::now();
    match transcribe_audio(profile, api_key, &prepared_audio, None, None, None, None) {
        Ok(_) => Ok(ConnectionTestResult {
            latency: started.elapsed(),
            detail: ConnectionTestDetail::ReturnedTimestampedLyrics,
        }),
        Err(error) if is_expected_empty_probe_result(&error) => Ok(ConnectionTestResult {
            latency: started.elapsed(),
            detail: ConnectionTestDetail::SilentProbeReturnedNoLyrics,
        }),
        Err(error) => Err(error),
    }
}

fn is_expected_empty_probe_result(error: &anyhow::Error) -> bool {
    let message = format!("{error:#}").to_ascii_lowercase();
    message.contains("did not contain timestamped lrc")
        || message.contains("lrc could not be parsed")
        || message.contains("did not include timestamped segments")
        || message.contains("did not contain content parts")
        || message.contains("did not contain text")
}
