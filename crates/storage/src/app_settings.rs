use crate::app_paths::AppPaths;
use crate::atomic_file::write_bytes_atomically;
use crate::localization::UiLanguage;
use anyhow::{Context, Result};
use lyrics_core::api_provider::ApiProviderProfile;
use lyrics_core::song_queue::EmbeddingPreferences;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

pub const SETTINGS_SCHEMA_VERSION: u32 = 2;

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
            theme: ThemePreference::System,
            font_scale: FontScalePreference::Default,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateSettings {
    pub check_updates_on_startup: bool,
    pub include_prereleases: bool,
    pub skipped_version: Option<String>,
}

impl Default for UpdateSettings {
    fn default() -> Self {
        Self {
            check_updates_on_startup: true,
            include_prereleases: env!("CARGO_PKG_VERSION").contains('-'),
            skipped_version: None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub schema_version: u32,
    pub ui: UiSettings,
    pub api_profiles: Vec<ApiProviderProfile>,
    pub active_api_profile_id: Option<Uuid>,
    pub embedding: EmbeddingPreferences,
    pub playback_volume: f32,
    pub max_concurrent_jobs: usize,
    pub updates: UpdateSettings,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            schema_version: SETTINGS_SCHEMA_VERSION,
            ui: UiSettings::default(),
            api_profiles: Vec::new(),
            active_api_profile_id: None,
            embedding: EmbeddingPreferences::default(),
            playback_volume: 1.0,
            max_concurrent_jobs: 2,
            updates: UpdateSettings::default(),
        }
    }
}

impl AppSettings {
    pub fn active_api_profile(&self) -> Option<&ApiProviderProfile> {
        self.active_api_profile_id
            .and_then(|id| self.api_profiles.iter().find(|profile| profile.id == id))
    }

    pub fn active_api_profile_mut(&mut self) -> Option<&mut ApiProviderProfile> {
        let id = self.active_api_profile_id?;
        self.api_profiles
            .iter_mut()
            .find(|profile| profile.id == id)
    }

    pub fn upsert_api_profile(&mut self, profile: ApiProviderProfile) {
        if let Some(existing) = self
            .api_profiles
            .iter_mut()
            .find(|existing| existing.id == profile.id)
        {
            *existing = profile;
        } else {
            self.api_profiles.push(profile);
        }
    }
}

#[derive(Clone, Debug)]
pub struct SettingsLoadWarning {
    pub message: String,
    pub corrupt_backup_path: Option<PathBuf>,
}

#[derive(Clone, Debug)]
pub struct LoadedSettings {
    pub settings: AppSettings,
    pub warning: Option<SettingsLoadWarning>,
}

pub fn load_settings(paths: &AppPaths) -> LoadedSettings {
    let settings_path = paths.settings_file();
    let Ok(bytes) = std::fs::read(&settings_path) else {
        return LoadedSettings {
            settings: AppSettings::default(),
            warning: None,
        };
    };
    match serde_json::from_slice::<AppSettings>(&bytes) {
        Ok(settings) if settings.schema_version == SETTINGS_SCHEMA_VERSION => LoadedSettings {
            settings,
            warning: None,
        },
        Ok(_) => {
            preserve_unreadable_settings(&settings_path, "incompatible settings schema version")
        }
        Err(error) => preserve_unreadable_settings(
            &settings_path,
            &format!("settings JSON could not be parsed: {error}"),
        ),
    }
}

pub fn save_settings(paths: &AppPaths, settings: &AppSettings) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(settings).context("failed to serialize settings")?;
    write_bytes_atomically(&paths.settings_file(), &bytes)
}

fn preserve_unreadable_settings(settings_path: &PathBuf, message: &str) -> LoadedSettings {
    let timestamp_milliseconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or_default();
    let backup_name = format!("settings.corrupt-{timestamp_milliseconds}.json");
    let backup_path = settings_path.with_file_name(backup_name);
    let corrupt_backup_path = std::fs::copy(settings_path, &backup_path)
        .ok()
        .map(|_| backup_path);
    LoadedSettings {
        settings: AppSettings::default(),
        warning: Some(SettingsLoadWarning {
            message: message.to_string(),
            corrupt_backup_path,
        }),
    }
}
