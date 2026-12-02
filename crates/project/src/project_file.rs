use anyhow::{Context, Result};
use lyrics_core::model::{GenerationProvenance, ModelSelection};
use lyrics_core::pipeline::{GeneratedSong, GenerationPreferences};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use uuid::Uuid;

pub const PROJECT_FORMAT_VERSION: u32 = 1;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Project {
    pub format_version: u32,
    pub id: Uuid,
    pub name: String,
    pub audio_path: PathBuf,
    pub output_directory: PathBuf,
    pub preferences: GenerationPreferences,
    pub selected_models: Vec<ModelSelection>,
    pub generated: Option<GeneratedSong>,
    pub provenance: Option<GenerationProvenance>,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

impl Project {
    pub fn new(name: String, audio_path: PathBuf, output_directory: PathBuf) -> Self {
        let now = chrono::Utc::now();
        Self {
            format_version: PROJECT_FORMAT_VERSION,
            id: Uuid::new_v4(),
            name,
            audio_path,
            output_directory,
            preferences: GenerationPreferences::default(),
            selected_models: Vec::new(),
            generated: None,
            provenance: None,
            created_at: now,
            updated_at: now,
        }
    }
}

pub fn save_project(path: &Path, project: &Project) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut project = project.clone();
    project.updated_at = chrono::Utc::now();
    let temporary_path = path.with_extension("lyricproj.tmp");
    std::fs::write(&temporary_path, serde_json::to_vec_pretty(&project)?)?;
    if cfg!(windows) && path.exists() {
        std::fs::remove_file(path)?;
    }
    std::fs::rename(&temporary_path, path)
        .with_context(|| format!("failed to replace {}", path.display()))?;
    Ok(())
}

pub fn load_project(path: &Path) -> Result<Project> {
    let bytes = std::fs::read(path)
        .with_context(|| format!("failed to read project {}", path.display()))?;
    let project: Project = serde_json::from_slice(&bytes)
        .with_context(|| format!("failed to decode project {}", path.display()))?;
    if project.format_version > PROJECT_FORMAT_VERSION {
        anyhow::bail!(
            "project format {} is newer than supported format {}",
            project.format_version,
            PROJECT_FORMAT_VERSION
        );
    }
    Ok(project)
}

pub fn list_projects(directory: &Path) -> Result<Vec<PathBuf>> {
    if !directory.exists() {
        return Ok(Vec::new());
    }
    let mut projects = std::fs::read_dir(directory)?
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .and_then(|extension| extension.to_str())
                .map(|extension| extension == "lyricproj")
                .unwrap_or(false)
        })
        .collect::<Vec<_>>();
    projects.sort();
    Ok(projects)
}
