use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StorageMode {
    Installed,
    Portable,
}

impl StorageMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Installed => "Installed",
            Self::Portable => "Portable",
        }
    }
}

#[derive(Clone, Debug)]
pub struct AppPaths {
    pub storage_mode: StorageMode,
    pub config_dir: PathBuf,
    pub state_dir: PathBuf,
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub logs_dir: PathBuf,
    pub models_dir: PathBuf,
    pub runtimes_dir: PathBuf,
    pub autosave_dir: PathBuf,
    pub download_tmp_dir: PathBuf,
    pub waveforms_dir: PathBuf,
    pub working_renders_dir: PathBuf,
}

impl AppPaths {
    pub fn resolve() -> Result<Self> {
        let portable_root = portable_data_root();
        let storage_mode = if portable_root.is_some() {
            StorageMode::Portable
        } else {
            StorageMode::Installed
        };
        let config_dir = configured_path("LYRICS_CONFIG_DIR")
            .or_else(|| portable_root.clone())
            .unwrap_or_else(default_config_dir);
        let state_dir = configured_path("LYRICS_STATE_DIR")
            .or_else(|| portable_root.clone())
            .unwrap_or_else(default_state_dir);
        let data_dir = configured_path("LYRICS_DATA_DIR")
            .or_else(|| portable_root.clone())
            .unwrap_or_else(default_data_dir);
        let cache_dir = configured_path("LYRICS_CACHE_DIR")
            .or_else(|| portable_root.as_ref().map(|root| root.join("cache")))
            .unwrap_or_else(default_cache_dir);
        let logs_dir = if let Some(root) = portable_root {
            root.join("logs")
        } else {
            default_logs_dir(&state_dir)
        };
        let models_dir = data_dir.join("models");
        Ok(Self {
            storage_mode,
            config_dir,
            state_dir,
            data_dir: data_dir.clone(),
            cache_dir: cache_dir.clone(),
            logs_dir,
            models_dir,
            runtimes_dir: data_dir.join("runtimes"),
            autosave_dir: data_dir.join("autosave"),
            download_tmp_dir: cache_dir.join("download-tmp"),
            waveforms_dir: cache_dir.join("waveforms"),
            working_renders_dir: cache_dir.join("working-renders"),
        })
    }

    pub fn settings_file(&self) -> PathBuf {
        self.config_dir.join("settings.json")
    }

    pub fn state_file(&self) -> PathBuf {
        self.state_dir.join("state.json")
    }

    pub fn working_render_directory(&self, project_id: Uuid) -> PathBuf {
        self.working_renders_dir.join(project_id.to_string())
    }

    pub fn ensure_directories(&self) -> Result<()> {
        for directory in [
            &self.config_dir,
            &self.state_dir,
            &self.data_dir,
            &self.cache_dir,
            &self.logs_dir,
            &self.models_dir,
            &self.runtimes_dir,
            &self.autosave_dir,
            &self.download_tmp_dir,
            &self.waveforms_dir,
            &self.working_renders_dir,
        ] {
            std::fs::create_dir_all(directory)
                .with_context(|| format!("failed to create {}", directory.display()))?;
        }
        mark_backup_excluded(&self.models_dir);
        Ok(())
    }
}

pub fn legacy_models_directory() -> PathBuf {
    home_directory().join(".cache").join("lyrics-generator-models")
}

pub fn legacy_models_directory_needs_migration(paths: &AppPaths) -> Option<PathBuf> {
    let legacy = legacy_models_directory();
    let legacy_has_content = directory_has_content(&legacy);
    let new_is_empty = !directory_has_content(&paths.models_dir);
    (legacy_has_content && new_is_empty && legacy != paths.models_dir).then_some(legacy)
}

pub fn directory_has_content(path: &Path) -> bool {
    std::fs::read_dir(path)
        .map(|mut entries| entries.next().is_some())
        .unwrap_or(false)
}

pub fn directory_size(path: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    entries
        .filter_map(|entry| entry.ok())
        .map(|entry| {
            let path = entry.path();
            let Ok(metadata) = entry.metadata() else {
                return 0;
            };
            if metadata.is_dir() {
                directory_size(&path)
            } else if metadata.is_file() {
                metadata.len()
            } else {
                0
            }
        })
        .sum()
}

pub fn clear_directory_contents(path: &Path) -> Result<()> {
    if !path.exists() {
        return Ok(());
    }
    for entry in std::fs::read_dir(path)? {
        let path = entry?.path();
        if path.is_dir() {
            std::fs::remove_dir_all(&path)?;
        } else {
            std::fs::remove_file(&path)?;
        }
    }
    Ok(())
}

pub fn move_directory_contents(source: &Path, target: &Path) -> Result<()> {
    std::fs::create_dir_all(target)?;
    for entry in std::fs::read_dir(source)? {
        let entry = entry?;
        let source_path = entry.path();
        let target_path = target.join(entry.file_name());
        if target_path.exists() {
            continue;
        }
        if std::fs::rename(&source_path, &target_path).is_err() {
            copy_recursively(&source_path, &target_path)?;
            if source_path.is_dir() {
                std::fs::remove_dir_all(&source_path)?;
            } else {
                std::fs::remove_file(&source_path)?;
            }
        }
    }
    Ok(())
}

pub fn copy_recursively(source: &Path, target: &Path) -> Result<()> {
    if source.is_dir() {
        std::fs::create_dir_all(target)?;
        for entry in std::fs::read_dir(source)? {
            let entry = entry?;
            let source_path = entry.path();
            copy_recursively(&source_path, &target.join(entry.file_name()))?;
        }
    } else {
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(source, target)?;
    }
    Ok(())
}

pub fn open_in_file_manager(path: &Path) -> Result<()> {
    std::fs::create_dir_all(path)?;
    let result = if cfg!(target_os = "macos") {
        std::process::Command::new("open").arg(path).spawn()
    } else if cfg!(target_os = "windows") {
        std::process::Command::new("explorer").arg(path).spawn()
    } else {
        std::process::Command::new("xdg-open").arg(path).spawn()
    };
    result
        .map(|_| ())
        .with_context(|| format!("failed to open {}", path.display()))
}

fn mark_backup_excluded(models_dir: &Path) {
    let marker = models_dir.join("CACHEDIR.TAG");
    if !marker.exists() {
        let _ = std::fs::write(
            marker,
            "Signature: 8a477f597d28d172789f06886806bc55\n# This directory contains downloaded machine-learning models that can be restored.\n",
        );
    }
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("xattr")
        .arg("-w")
        .arg("com.apple.metadata:com_apple_backup_excludeItem")
        .arg("com.apple.metadata:com_apple_backup_excludeItem")
        .arg(models_dir)
        .status();
}

fn portable_data_root() -> Option<PathBuf> {
    let executable = std::env::current_exe().ok()?;
    let directory = executable.parent()?;
    let marker = directory.join("portable");
    let data = directory.join("data");
    (marker.exists() || data.exists()).then_some(data)
}

fn configured_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
}

fn default_config_dir() -> PathBuf {
    if cfg!(target_os = "windows") {
        std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home_directory().join("AppData").join("Roaming"))
            .join("lyrics-generator")
    } else if cfg!(target_os = "macos") {
        home_directory()
            .join("Library")
            .join("Application Support")
            .join("lyrics-generator")
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home_directory().join(".config"))
            .join("lyrics-generator")
    }
}

fn default_state_dir() -> PathBuf {
    if cfg!(target_os = "windows") {
        std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home_directory().join("AppData").join("Local"))
            .join("lyrics-generator")
    } else if cfg!(target_os = "macos") {
        home_directory()
            .join("Library")
            .join("Application Support")
            .join("lyrics-generator")
    } else {
        std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home_directory().join(".local").join("state"))
            .join("lyrics-generator")
    }
}

fn default_data_dir() -> PathBuf {
    if cfg!(target_os = "windows") {
        std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home_directory().join("AppData").join("Local"))
            .join("lyrics-generator")
    } else if cfg!(target_os = "macos") {
        home_directory()
            .join("Library")
            .join("Application Support")
            .join("lyrics-generator")
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home_directory().join(".local").join("share"))
            .join("lyrics-generator")
    }
}

fn default_cache_dir() -> PathBuf {
    if cfg!(target_os = "windows") {
        std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home_directory().join("AppData").join("Local"))
            .join("lyrics-generator")
            .join("cache")
    } else if cfg!(target_os = "macos") {
        home_directory()
            .join("Library")
            .join("Caches")
            .join("lyrics-generator")
    } else {
        std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home_directory().join(".cache"))
            .join("lyrics-generator")
    }
}

fn default_logs_dir(state_dir: &Path) -> PathBuf {
    if cfg!(target_os = "windows") {
        std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home_directory().join("AppData").join("Local"))
            .join("lyrics-generator")
            .join("logs")
    } else if cfg!(target_os = "macos") {
        home_directory()
            .join("Library")
            .join("Logs")
            .join("lyrics-generator")
    } else {
        state_dir.join("logs")
    }
}

fn home_directory() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

