use crate::localization::UiLanguage;
use crate::paths::AppPaths;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const SETTINGS_SCHEMA_VERSION: u32 = 1;
pub const STATE_SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum ThemePreference {
    Dark,
    Light,
    System,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum FontScalePreference {
    Compact,
    Default,
    Large,
}

impl FontScalePreference {
    pub fn multiplier(self) -> f32 {
        match self {
            Self::Compact => 0.92,
            Self::Default => 1.0,
            Self::Large => 1.12,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum BackendPreference {
    Auto,
    Cpu,
    Vulkan,
    Metal,
    DirectX,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum LyricEngineMode {
    Local,
    Cloud,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum CloudProviderPreset {
    HuggingFace,
    OpenAi,
    OpenRouter,
    Groq,
    Together,
    DeepSeek,
    Custom,
}

impl CloudProviderPreset {
    pub fn label(self) -> &'static str {
        match self {
            Self::HuggingFace => "Hugging Face",
            Self::OpenAi => "OpenAI",
            Self::OpenRouter => "OpenRouter",
            Self::Groq => "Groq",
            Self::Together => "Together",
            Self::DeepSeek => "DeepSeek",
            Self::Custom => "Custom",
        }
    }

    pub fn default_base_url(self) -> &'static str {
        match self {
            Self::HuggingFace => "https://router.huggingface.co/v1",
            Self::OpenAi => "https://api.openai.com/v1",
            Self::OpenRouter => "https://openrouter.ai/api/v1",
            Self::Groq => "https://api.groq.com/openai/v1",
            Self::Together => "https://api.together.xyz/v1",
            Self::DeepSeek => "https://api.deepseek.com/v1",
            Self::Custom => "",
        }
    }

    pub fn environment_variables(self) -> &'static [&'static str] {
        match self {
            Self::HuggingFace => &["HF_TOKEN", "HUGGING_FACE_HUB_TOKEN"],
            Self::OpenAi => &["OPENAI_API_KEY"],
            Self::OpenRouter => &["OPENROUTER_API_KEY"],
            Self::Groq => &["GROQ_API_KEY"],
            Self::Together => &["TOGETHER_API_KEY"],
            Self::DeepSeek => &["DEEPSEEK_API_KEY"],
            Self::Custom => &["LYRICS_CLOUD_API_KEY"],
        }
    }

    pub fn ordered() -> &'static [Self] {
        &[
            Self::HuggingFace,
            Self::OpenAi,
            Self::OpenRouter,
            Self::Groq,
            Self::Together,
            Self::DeepSeek,
            Self::Custom,
        ]
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct UiSettings {
    pub language: UiLanguage,
    pub theme: ThemePreference,
    pub font_scale: FontScalePreference,
}

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            language: UiLanguage::English,
            theme: ThemePreference::Dark,
            font_scale: FontScalePreference::Default,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct RuntimeSettings {
    pub preferred_backend: BackendPreference,
}

impl Default for RuntimeSettings {
    fn default() -> Self {
        Self {
            preferred_backend: BackendPreference::Auto,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct CloudSettings {
    pub enabled: bool,
    pub provider_preset: CloudProviderPreset,
    pub base_url: String,
    pub model: String,
    pub timeout_seconds: u64,
    pub store_key_in_keychain: bool,
}

impl Default for CloudSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            provider_preset: CloudProviderPreset::HuggingFace,
            base_url: CloudProviderPreset::HuggingFace.default_base_url().to_string(),
            model: String::new(),
            timeout_seconds: 90,
            store_key_in_keychain: false,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct LyricEngineSettings {
    pub mode: LyricEngineMode,
    pub cloud: CloudSettings,
}

impl Default for LyricEngineSettings {
    fn default() -> Self {
        Self {
            mode: LyricEngineMode::Local,
            cloud: CloudSettings::default(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub schema_version: u32,
    pub ui: UiSettings,
    pub runtime: RuntimeSettings,
    pub lyric_engine: LyricEngineSettings,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            schema_version: SETTINGS_SCHEMA_VERSION,
            ui: UiSettings::default(),
            runtime: RuntimeSettings::default(),
            lyric_engine: LyricEngineSettings::default(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AppState {
    pub schema_version: u32,
    pub models_directory: Option<PathBuf>,
    pub llama_cli_path: Option<PathBuf>,
    pub active_local_model_path: Option<PathBuf>,
    pub last_export_directory: Option<PathBuf>,
    pub recent_projects: Vec<PathBuf>,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            schema_version: STATE_SCHEMA_VERSION,
            models_directory: None,
            llama_cli_path: None,
            active_local_model_path: None,
            last_export_directory: None,
            recent_projects: Vec::new(),
        }
    }
}

pub fn load_settings(paths: &AppPaths) -> AppSettings {
    std::fs::read(paths.settings_file())
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

pub fn save_settings(paths: &AppPaths, settings: &AppSettings) -> Result<()> {
    write_json_atomically(&paths.settings_file(), settings)
}

pub fn load_state(paths: &AppPaths) -> AppState {
    std::fs::read(paths.state_file())
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

pub fn save_state(paths: &AppPaths, state: &AppState) -> Result<()> {
    write_json_atomically(&paths.state_file(), state)
}

pub fn with_recent_project(mut state: AppState, path: PathBuf) -> AppState {
    state.recent_projects.retain(|recent| recent != &path);
    state.recent_projects.insert(0, path);
    state.recent_projects.truncate(8);
    state
}

pub fn effective_models_directory(paths: &AppPaths, state: &AppState) -> PathBuf {
    state
        .models_directory
        .clone()
        .unwrap_or_else(|| paths.models_dir.clone())
}

fn write_json_atomically<T: Serialize>(path: &std::path::Path, value: &T) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temporary_path = path.with_extension("json.tmp");
    std::fs::write(&temporary_path, serde_json::to_vec_pretty(value)?)?;
    if cfg!(windows) && path.exists() {
        std::fs::remove_file(path)?;
    }
    std::fs::rename(&temporary_path, path)
        .with_context(|| format!("failed to replace {}", path.display()))?;
    Ok(())
}
