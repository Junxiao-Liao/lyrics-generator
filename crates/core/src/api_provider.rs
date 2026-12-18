use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ApiProviderPreset {
    OpenRouter,
    GoogleGemini,
    OpenAiChatAudio,
    OpenAiTranscription,
    GroqTranscription,
    CustomOpenAiChatAudio,
    CustomOpenAiTranscription,
    CustomGemini,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioApiProtocol {
    OpenAiCompatibleChatAudio,
    GoogleGeminiNative,
    OpenAiCompatibleTranscription,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ApiKeyPersistenceMode {
    Encrypted,
    SessionOnly,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiProviderProfile {
    pub id: Uuid,
    pub display_name: String,
    pub preset: ApiProviderPreset,
    pub protocol: AudioApiProtocol,
    pub base_url: String,
    pub selected_model_id: String,
    #[serde(default = "default_request_timeout_seconds")]
    pub request_timeout_seconds: u64,
    #[serde(default = "default_api_key_persistence_mode")]
    pub api_key_persistence: ApiKeyPersistenceMode,
}

fn default_request_timeout_seconds() -> u64 {
    180
}

fn default_api_key_persistence_mode() -> ApiKeyPersistenceMode {
    ApiKeyPersistenceMode::Encrypted
}

impl ApiProviderProfile {
    pub fn new(preset: ApiProviderPreset) -> Self {
        Self {
            id: Uuid::new_v4(),
            display_name: preset.label().to_string(),
            preset,
            protocol: preset.protocol(),
            base_url: preset.default_base_url().to_string(),
            selected_model_id: String::new(),
            request_timeout_seconds: 180,
            api_key_persistence: ApiKeyPersistenceMode::Encrypted,
        }
    }

    pub fn has_endpoint(&self) -> bool {
        !self.base_url.trim().is_empty()
    }

    pub fn is_configured(&self) -> bool {
        self.has_endpoint() && !self.selected_model_id.trim().is_empty()
    }

    pub fn persists_api_keys(&self) -> bool {
        matches!(self.api_key_persistence, ApiKeyPersistenceMode::Encrypted)
    }
}

impl ApiProviderPreset {
    pub fn label(self) -> &'static str {
        match self {
            Self::OpenRouter => "OpenRouter",
            Self::GoogleGemini => "Google Gemini",
            Self::OpenAiChatAudio => "OpenAI Audio Chat",
            Self::OpenAiTranscription => "OpenAI Transcription",
            Self::GroqTranscription => "Groq Whisper",
            Self::CustomOpenAiChatAudio => "Custom Chat Audio",
            Self::CustomOpenAiTranscription => "Custom Whisper",
            Self::CustomGemini => "Custom Gemini",
        }
    }

    pub fn default_base_url(self) -> &'static str {
        match self {
            Self::OpenRouter => "https://openrouter.ai/api/v1",
            Self::GoogleGemini => "https://generativelanguage.googleapis.com/v1beta",
            Self::OpenAiChatAudio | Self::OpenAiTranscription => "https://api.openai.com/v1",
            Self::GroqTranscription => "https://api.groq.com/openai/v1",
            Self::CustomOpenAiChatAudio | Self::CustomOpenAiTranscription | Self::CustomGemini => {
                ""
            }
        }
    }

    pub fn protocol(self) -> AudioApiProtocol {
        match self {
            Self::OpenRouter | Self::OpenAiChatAudio | Self::CustomOpenAiChatAudio => {
                AudioApiProtocol::OpenAiCompatibleChatAudio
            }
            Self::GoogleGemini | Self::CustomGemini => AudioApiProtocol::GoogleGeminiNative,
            Self::OpenAiTranscription
            | Self::GroqTranscription
            | Self::CustomOpenAiTranscription => AudioApiProtocol::OpenAiCompatibleTranscription,
        }
    }

    pub fn ordered() -> &'static [Self] {
        &[
            Self::GoogleGemini,
            Self::OpenRouter,
            Self::OpenAiChatAudio,
            Self::OpenAiTranscription,
            Self::GroqTranscription,
            Self::CustomOpenAiChatAudio,
            Self::CustomOpenAiTranscription,
            Self::CustomGemini,
        ]
    }

    pub fn supports_follow_up_refinement(self) -> bool {
        matches!(
            self.protocol(),
            AudioApiProtocol::OpenAiCompatibleChatAudio | AudioApiProtocol::GoogleGeminiNative
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioModelDescriptor {
    pub model_id: String,
    pub display_name: String,
    pub protocol: AudioApiProtocol,
    pub verified_audio_input: bool,
    pub supports_follow_up_refinement: bool,
    pub context_length: Option<u64>,
    pub pricing_summary: Option<String>,
}
