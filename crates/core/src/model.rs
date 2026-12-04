use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub enum ModelRole {
    MusicCaptioner,
    LyricGenerator,
    SymbolicComposer,
    BeatTracker,
    PitchExtractor,
    SourceSeparator,
    SingingRenderer,
    VoiceReference,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub enum RuntimeFamily {
    LlamaCppGguf,
    AudioCppGguf,
    Onnx,
    EmbeddedRust,
    ExternalCommand,
    OpenAiCompatibleApi,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct CloudApiModelConfig {
    pub enabled: bool,
    pub base_url: String,
    pub model: String,
    #[serde(skip)]
    pub api_key: Option<String>,
    pub timeout_seconds: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,
}

impl Default for CloudApiModelConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            base_url: String::new(),
            model: String::new(),
            api_key: None,
            timeout_seconds: 90,
            max_output_tokens: None,
            temperature: None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum LicenseRisk {
    Permissive,
    Copyleft,
    NonCommercial,
    ResearchOnly,
    Unknown,
    Conflicting,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct LicenseInfo {
    pub identifier: String,
    pub upstream_license: Option<String>,
    pub redistribution_license: Option<String>,
    pub risk: LicenseRisk,
    pub requires_acknowledgement: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ModelContract {
    pub role: ModelRole,
    pub contract_version: u32,
    pub required_inputs: Vec<String>,
    pub optional_inputs: Vec<String>,
    pub output_type: String,
    pub languages: Vec<String>,
    pub runtime_families: Vec<RuntimeFamily>,
    pub capabilities: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ModelFile {
    pub path: String,
    pub size_bytes: u64,
    pub sha256: Option<String>,
    pub required: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ModelPackage {
    pub repository: String,
    pub revision: String,
    pub files: Vec<ModelFile>,
    pub contract: ModelContract,
    pub license: LicenseInfo,
    pub local_directory: Option<String>,
}

impl ModelPackage {
    pub fn total_size_bytes(&self) -> u64 {
        self.files.iter().map(|file| file.size_bytes).sum()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ModelSelection {
    pub role: ModelRole,
    pub repository: String,
    pub revision: String,
    pub quantization: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct RuntimeProvenance {
    pub runtime_family: RuntimeFamily,
    pub runtime_version: String,
    pub executable_hash: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct GenerationProvenance {
    pub selected_models: Vec<ModelSelection>,
    pub runtimes: Vec<RuntimeProvenance>,
    pub pipeline_version: u32,
    pub created_at: chrono::DateTime<chrono::Utc>,
}
