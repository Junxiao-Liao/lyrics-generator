use lyrics_core::api_provider::{ApiProviderPreset, ApiProviderProfile};
use lyrics_storage::app_paths::AppPaths;
use lyrics_storage::secret_store::{self, SecretStorageBackend};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApiKeySource {
    OsKeychain,
    EncryptedLocalVault,
    SessionMemory,
    EnvironmentVariable(String),
}

#[derive(Clone)]
pub struct ResolvedApiKey {
    pub secret: String,
    pub source: ApiKeySource,
}

impl std::fmt::Debug for ResolvedApiKey {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ResolvedApiKey")
            .field("secret", &"<redacted>")
            .field("source", &self.source)
            .finish()
    }
}

pub fn resolve_api_key(
    paths: &AppPaths,
    profile: &ApiProviderProfile,
    session_memory_key: Option<&str>,
) -> Option<ResolvedApiKey> {
    if profile.persists_api_keys() {
        if let Ok(Some((secret, backend))) = secret_store::load_profile_api_key(paths, profile.id) {
            return Some(ResolvedApiKey {
                secret,
                source: match backend {
                    SecretStorageBackend::OsKeychain => ApiKeySource::OsKeychain,
                    SecretStorageBackend::EncryptedLocalVault => ApiKeySource::EncryptedLocalVault,
                },
            });
        }
    }
    if let Some(secret) = session_memory_key.filter(|secret| !secret.trim().is_empty()) {
        return Some(ResolvedApiKey {
            secret: secret.trim().to_string(),
            source: ApiKeySource::SessionMemory,
        });
    }
    environment_variable_names(profile.preset)
        .iter()
        .find_map(|name| {
            std::env::var(name)
                .ok()
                .filter(|secret| !secret.trim().is_empty())
                .map(|secret| ResolvedApiKey {
                    secret: secret.trim().to_string(),
                    source: ApiKeySource::EnvironmentVariable((*name).to_string()),
                })
        })
}

pub fn environment_variable_names(preset: ApiProviderPreset) -> &'static [&'static str] {
    match preset {
        ApiProviderPreset::OpenRouter => &["OPENROUTER_API_KEY", "LYRICS_API_KEY"],
        ApiProviderPreset::GoogleGemini | ApiProviderPreset::CustomGemini => {
            &["GEMINI_API_KEY", "GOOGLE_API_KEY", "LYRICS_API_KEY"]
        }
        ApiProviderPreset::OpenAiChatAudio
        | ApiProviderPreset::OpenAiTranscription
        | ApiProviderPreset::CustomOpenAiChatAudio
        | ApiProviderPreset::CustomOpenAiTranscription => &["OPENAI_API_KEY", "LYRICS_API_KEY"],
        ApiProviderPreset::GroqTranscription => &["GROQ_API_KEY", "LYRICS_API_KEY"],
    }
}
