use lyrics_core::model::{
    LicenseInfo, LicenseRisk, ModelContract, ModelFile, ModelPackage, ModelRole, RuntimeFamily,
};

pub fn curated_model_catalog() -> Vec<ModelPackage> {
    vec![
        gguf_text_model(
            "Qwen/Qwen3-4B-GGUF",
            "main",
            "Qwen3-4B-Q4_K_M.gguf",
            2_500_000_000,
            "apache-2.0",
        ),
        music_captioner(),
        generic_audio_language_model(),
        soulx_singer(),
    ]
}

fn gguf_text_model(
    repository: &str,
    revision: &str,
    file: &str,
    size: u64,
    license: &str,
) -> ModelPackage {
    ModelPackage {
        repository: repository.to_string(),
        revision: revision.to_string(),
        files: vec![ModelFile {
            path: file.to_string(),
            size_bytes: size,
            sha256: None,
            required: true,
        }],
        contract: ModelContract {
            role: ModelRole::LyricGenerator,
            contract_version: 1,
            required_inputs: vec!["structural-brief".to_string()],
            optional_inputs: vec!["semantic-brief".to_string()],
            output_type: "application/json".to_string(),
            languages: vec!["en".to_string(), "zh-Hans".to_string()],
            runtime_families: vec![RuntimeFamily::LlamaCppGguf],
            capabilities: vec!["offline".to_string(), "structured-output".to_string()],
        },
        license: permissive_license(license),
        local_directory: None,
    }
}

fn music_captioner() -> ModelPackage {
    ModelPackage {
        repository: "tpsjr7/acestep-captioner-GGUF".to_string(),
        revision: "main".to_string(),
        files: vec![
            ModelFile {
                path: "acestep-captioner-Q4_K_M.gguf".to_string(),
                size_bytes: 4_680_000_000,
                sha256: None,
                required: true,
            },
            ModelFile {
                path: "mmproj-acestep-captioner-bf16.gguf".to_string(),
                size_bytes: 2_650_000_000,
                sha256: None,
                required: true,
            },
        ],
        contract: ModelContract {
            role: ModelRole::MusicCaptioner,
            contract_version: 1,
            required_inputs: vec!["audio/wav".to_string()],
            optional_inputs: vec!["duration-hint".to_string()],
            output_type: "text/plain".to_string(),
            languages: vec!["en".to_string()],
            runtime_families: vec![RuntimeFamily::LlamaCppGguf],
            capabilities: vec!["audio-input".to_string(), "music-captioning".to_string()],
        },
        license: permissive_license("mit"),
        local_directory: None,
    }
}

fn generic_audio_language_model() -> ModelPackage {
    ModelPackage {
        repository: "ggml-org/Qwen2.5-Omni-3B-GGUF".to_string(),
        revision: "main".to_string(),
        files: vec![
            ModelFile {
                path: "Qwen2.5-Omni-3B-Q4_K_M.gguf".to_string(),
                size_bytes: 2_100_000_000,
                sha256: None,
                required: true,
            },
            ModelFile {
                path: "mmproj-Qwen2.5-Omni-3B-Q8_0.gguf".to_string(),
                size_bytes: 1_540_000_000,
                sha256: None,
                required: true,
            },
        ],
        contract: ModelContract {
            role: ModelRole::MusicCaptioner,
            contract_version: 1,
            required_inputs: vec!["audio/wav".to_string()],
            optional_inputs: vec!["text-prompt".to_string()],
            output_type: "text/plain".to_string(),
            languages: vec!["en".to_string(), "zh-Hans".to_string()],
            runtime_families: vec![RuntimeFamily::LlamaCppGguf],
            capabilities: vec!["audio-input".to_string(), "text-generation".to_string()],
        },
        license: LicenseInfo {
            identifier: "other".to_string(),
            upstream_license: Some("qwen-research-or-other".to_string()),
            redistribution_license: None,
            risk: LicenseRisk::Unknown,
            requires_acknowledgement: true,
        },
        local_directory: None,
    }
}

fn soulx_singer() -> ModelPackage {
    ModelPackage {
        repository: "audio-cpp/SoulX-Singer-GGUF".to_string(),
        revision: "main".to_string(),
        files: vec![
            ModelFile {
                path: "soulx-singer-q8_0.gguf".to_string(),
                size_bytes: 1_170_000_000,
                sha256: None,
                required: true,
            },
            ModelFile {
                path: "rosvot-q8_0.gguf".to_string(),
                size_bytes: 460_000_000,
                sha256: None,
                required: true,
            },
        ],
        contract: ModelContract {
            role: ModelRole::SingingRenderer,
            contract_version: 1,
            required_inputs: vec![
                "phonemes".to_string(),
                "note_pitch".to_string(),
                "note_duration_sec".to_string(),
                "reference_voice".to_string(),
            ],
            optional_inputs: vec!["f0".to_string(), "style_embedding".to_string()],
            output_type: "audio/wav".to_string(),
            languages: vec!["en".to_string(), "zh-Hans".to_string(), "yue".to_string()],
            runtime_families: vec![RuntimeFamily::AudioCppGguf],
            capabilities: vec!["score-control".to_string(), "melody-control".to_string(), "offline".to_string()],
        },
        license: permissive_license("apache-2.0"),
        local_directory: None,
    }
}

fn permissive_license(identifier: &str) -> LicenseInfo {
    LicenseInfo {
        identifier: identifier.to_string(),
        upstream_license: Some(identifier.to_string()),
        redistribution_license: Some(identifier.to_string()),
        risk: LicenseRisk::Permissive,
        requires_acknowledgement: false,
    }
}
