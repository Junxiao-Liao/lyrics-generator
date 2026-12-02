use lyrics_core::model::{ModelPackage, ModelRole, RuntimeFamily};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum CompatibilityStatus {
    Compatible,
    CompatibleWithWarnings,
    Incompatible,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct CompatibilityReport {
    pub status: CompatibilityStatus,
    pub problems: Vec<String>,
    pub warnings: Vec<String>,
    pub missing_required_files: Vec<String>,
    pub total_size_bytes: u64,
}

pub fn assess_package(
    package: &ModelPackage,
    expected_role: ModelRole,
    runtime_family: RuntimeFamily,
) -> CompatibilityReport {
    let mut problems = Vec::new();
    let mut warnings = Vec::new();
    if package.contract.role != expected_role {
        problems.push(format!(
            "model role does not match requested role"
        ));
    }
    if !package.contract.runtime_families.contains(&runtime_family) {
        problems.push("model does not support the selected runtime family".to_string());
    }
    let missing_required_files = package
        .files
        .iter()
        .filter(|file| file.required && file.path.trim().is_empty())
        .map(|file| file.path.clone())
        .collect::<Vec<_>>();
    if package.files.iter().all(|file| !file.path.ends_with(".gguf"))
        && matches!(runtime_family, RuntimeFamily::LlamaCppGguf | RuntimeFamily::AudioCppGguf)
    {
        problems.push("selected GGUF runtime package contains no GGUF file".to_string());
    }
    if package.contract.role == ModelRole::SingingRenderer
        && !package
            .contract
            .required_inputs
            .iter()
            .any(|input| input == "phonemes")
    {
        warnings.push("singing renderer does not declare phoneme input".to_string());
    }
    if package.license.requires_acknowledgement {
        warnings.push("license or redistribution provenance requires explicit acknowledgement".to_string());
    }
    let status = if !problems.is_empty() {
        CompatibilityStatus::Incompatible
    } else if warnings.is_empty() {
        CompatibilityStatus::Compatible
    } else {
        CompatibilityStatus::CompatibleWithWarnings
    };
    CompatibilityReport {
        status,
        problems,
        warnings,
        missing_required_files,
        total_size_bytes: package.total_size_bytes(),
    }
}
