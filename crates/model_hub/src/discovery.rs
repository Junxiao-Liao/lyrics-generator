use crate::api::HuggingFaceClient;
use anyhow::Result;
use lyrics_core::model::{
    LicenseInfo, LicenseRisk, ModelContract, ModelFile, ModelPackage, ModelRole, RuntimeFamily,
};

pub fn search_model_packages(
    client: &HuggingFaceClient,
    query: &str,
    limit: usize,
) -> Result<Vec<ModelPackage>> {
    let models = client.search_models(query, limit)?;
    Ok(models.iter().map(package_from_model_info).collect())
}

pub fn search_cloud_model_packages(
    client: &HuggingFaceClient,
    query: &str,
    limit: usize,
) -> Result<Vec<ModelPackage>> {
    let models = client.search_inference_models(query, limit)?;
    Ok(models
        .iter()
        .map(|info| {
            let mut package = package_from_model_info(info);
            package.contract.role = ModelRole::LyricGenerator;
            package.contract.required_inputs = required_inputs(&ModelRole::LyricGenerator);
            package.contract.output_type = output_type(&ModelRole::LyricGenerator);
            if !package
                .contract
                .runtime_families
                .contains(&RuntimeFamily::OpenAiCompatibleApi)
            {
                package
                    .contract
                    .runtime_families
                    .push(RuntimeFamily::OpenAiCompatibleApi);
            }
            if !package
                .contract
                .capabilities
                .iter()
                .any(|capability| capability == "cloud-api")
            {
                package.contract.capabilities.push("cloud-api".to_string());
            }
            package
        })
        .collect())
}

pub fn package_from_model_info(info: &crate::api::HfModelInfo) -> ModelPackage {
    let role = infer_role(info);
    let runtime_family = infer_runtime_family(info, &role);
    let files = select_model_files(info);
    let revision = info.sha.clone().unwrap_or_else(|| "main".to_string());
    let languages = infer_languages(info);
    ModelPackage {
        repository: info.id.clone(),
        revision,
        files,
        contract: ModelContract {
            role: role.clone(),
            contract_version: 1,
            required_inputs: required_inputs(&role),
            optional_inputs: Vec::new(),
            output_type: output_type(&role),
            languages,
            runtime_families: vec![runtime_family],
            capabilities: infer_capabilities(info),
        },
        license: infer_license(info),
        local_directory: None,
    }
}

fn infer_role(info: &crate::api::HfModelInfo) -> ModelRole {
    let text = format!("{} {}", info.id, info.tags.join(" ")).to_lowercase();
    if contains_any(&text, &["soulx", "singer", "svs", "singing"]) {
        ModelRole::SingingRenderer
    } else if contains_any(&text, &["acestep", "caption", "music understanding", "omni"]) {
        ModelRole::MusicCaptioner
    } else if contains_any(&text, &["basic-pitch", "pitch", "crepe"]) {
        ModelRole::PitchExtractor
    } else if contains_any(&text, &["beat", "downbeat"]) {
        ModelRole::BeatTracker
    } else if contains_any(&text, &["demucs", "separator", "source-separation"]) {
        ModelRole::SourceSeparator
    } else if contains_any(&text, &["songcomposer", "melody composition", "symbolic music"]) {
        ModelRole::SymbolicComposer
    } else {
        ModelRole::LyricGenerator
    }
}

fn infer_runtime_family(info: &crate::api::HfModelInfo, role: &ModelRole) -> RuntimeFamily {
    let has_gguf = info
        .siblings
        .iter()
        .any(|file| file.rfilename.to_lowercase().ends_with(".gguf"));
    let has_onnx = info
        .siblings
        .iter()
        .any(|file| file.rfilename.to_lowercase().ends_with(".onnx"));
    if has_gguf {
        if matches!(role, ModelRole::SingingRenderer) {
            RuntimeFamily::AudioCppGguf
        } else {
            RuntimeFamily::LlamaCppGguf
        }
    } else if has_onnx {
        RuntimeFamily::Onnx
    } else {
        RuntimeFamily::ExternalCommand
    }
}

fn select_model_files(info: &crate::api::HfModelInfo) -> Vec<ModelFile> {
    let siblings = &info.siblings;
    let ggufs = siblings
        .iter()
        .filter(|file| file.rfilename.to_lowercase().ends_with(".gguf"))
        .collect::<Vec<_>>();
    if !ggufs.is_empty() {
        let mut selected = Vec::new();
        let main_file = ggufs
            .iter()
            .filter(|file| !file.rfilename.to_lowercase().contains("mmproj"))
            .min_by_key(|file| quantization_rank(&file.rfilename))
            .copied();
        if let Some(file) = main_file {
            selected.push(file.clone());
        }
        if let Some(projector) = ggufs
            .iter()
            .filter(|file| file.rfilename.to_lowercase().contains("mmproj"))
            .min_by_key(|file| quantization_rank(&file.rfilename))
            .copied()
        {
            selected.push(projector.clone());
        }
        return selected
            .into_iter()
            .map(|file| ModelFile {
                path: file.rfilename,
                size_bytes: file.size.unwrap_or(0),
                sha256: None,
                required: true,
            })
            .collect();
    }
    siblings
        .iter()
        .filter(|file| {
            let lower = file.rfilename.to_lowercase();
            lower.ends_with(".onnx")
                || lower.ends_with(".onnx.data")
                || lower.ends_with(".onnx_data")
                || lower.ends_with("config.json")
                || lower.ends_with("tokenizer.json")
        })
        .map(|file| ModelFile {
            path: file.rfilename.clone(),
            size_bytes: file.size.unwrap_or(0),
            sha256: None,
            required: true,
        })
        .collect()
}

fn quantization_rank(path: &str) -> usize {
    let lower = path.to_lowercase();
    if lower.contains("q4_k_m") {
        0
    } else if lower.contains("q4") {
        1
    } else if lower.contains("q5") {
        2
    } else if lower.contains("q8") {
        3
    } else if lower.contains("bf16") || lower.contains("f16") {
        4
    } else {
        5
    }
}

fn infer_languages(info: &crate::api::HfModelInfo) -> Vec<String> {
    let mut languages = info
        .tags
        .iter()
        .filter_map(|tag| tag.strip_prefix("language:").map(str::to_string))
        .collect::<Vec<_>>();
    if languages.is_empty() {
        languages.push("en".to_string());
    }
    languages
}

fn infer_capabilities(info: &crate::api::HfModelInfo) -> Vec<String> {
    let mut capabilities = vec!["offline".to_string()];
    let text = format!("{} {}", info.id, info.tags.join(" ")).to_lowercase();
    if contains_any(&text, &["audio", "omni", "music"]) {
        capabilities.push("audio-input".to_string());
    }
    if contains_any(&text, &["json", "structured", "instruct"]) {
        capabilities.push("structured-output".to_string());
    }
    capabilities
}

fn required_inputs(role: &ModelRole) -> Vec<String> {
    match role {
        ModelRole::MusicCaptioner => vec!["audio/wav".to_string()],
        ModelRole::LyricGenerator => vec!["structural-brief".to_string()],
        ModelRole::SymbolicComposer => vec!["symbolic-melody".to_string()],
        ModelRole::BeatTracker | ModelRole::PitchExtractor | ModelRole::SourceSeparator => {
            vec!["audio/wav".to_string()]
        }
        ModelRole::SingingRenderer => vec![
            "phonemes".to_string(),
            "note_pitch".to_string(),
            "note_duration_sec".to_string(),
            "reference_voice".to_string(),
        ],
        ModelRole::VoiceReference => vec!["reference.wav".to_string()],
    }
}

fn output_type(role: &ModelRole) -> String {
    match role {
        ModelRole::MusicCaptioner => "text/plain".to_string(),
        ModelRole::LyricGenerator | ModelRole::SymbolicComposer => "application/json".to_string(),
        ModelRole::BeatTracker | ModelRole::PitchExtractor | ModelRole::SourceSeparator => {
            "application/json".to_string()
        }
        ModelRole::SingingRenderer => "audio/wav".to_string(),
        ModelRole::VoiceReference => "audio/wav".to_string(),
    }
}

fn infer_license(info: &crate::api::HfModelInfo) -> LicenseInfo {
    let tag_license = info
        .tags
        .iter()
        .find_map(|tag| tag.strip_prefix("license:").map(str::to_string));
    let card_license = info
        .card_data
        .as_ref()
        .and_then(|card| card.get("license"))
        .and_then(|license| license.as_str())
        .map(str::to_string);
    let identifier = tag_license
        .or(card_license)
        .unwrap_or_else(|| "unknown".to_string());
    let lower = identifier.to_lowercase();
    let risk = if contains_any(&lower, &["apache", "mit", "bsd", "isc"]) {
        LicenseRisk::Permissive
    } else if contains_any(&lower, &["gpl", "agpl", "lgpl", "cc-by-sa"]) {
        LicenseRisk::Copyleft
    } else if contains_any(&lower, &["non-commercial", "noncommercial", "cc-by-nc"]) {
        LicenseRisk::NonCommercial
    } else if contains_any(&lower, &["research"]) {
        LicenseRisk::ResearchOnly
    } else {
        LicenseRisk::Unknown
    };
    LicenseInfo {
        identifier,
        upstream_license: None,
        redistribution_license: None,
        risk,
        requires_acknowledgement: true,
    }
}

fn contains_any(text: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| text.contains(needle))
}
