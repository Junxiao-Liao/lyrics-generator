use crate::app_paths::AppPaths;
use crate::atomic_file::write_bytes_atomically;
use crate::localization::UiLanguage;
use anyhow::{Context, Result};
use lyrics_core::api_provider::ApiProviderProfile;
use lyrics_core::song_queue::ExportPreferences;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

pub const SETTINGS_SCHEMA_VERSION: u32 = 4;
pub const MIN_FONT_SCALE_PERCENT: u16 = 75;
pub const MAX_FONT_SCALE_PERCENT: u16 = 200;
pub const FONT_SCALE_STEP_PERCENT: u16 = 5;
pub const DEFAULT_FONT_SCALE_PERCENT: u16 = 100;

pub fn normalize_font_scale_percent(percent: u16) -> u16 {
    let clamped = percent.clamp(MIN_FONT_SCALE_PERCENT, MAX_FONT_SCALE_PERCENT);
    let offset = clamped - MIN_FONT_SCALE_PERCENT;
    let snapped_offset = ((offset + FONT_SCALE_STEP_PERCENT / 2) / FONT_SCALE_STEP_PERCENT)
        * FONT_SCALE_STEP_PERCENT;
    (MIN_FONT_SCALE_PERCENT + snapped_offset).min(MAX_FONT_SCALE_PERCENT)
}

pub fn font_scale_multiplier(percent: u16) -> f32 {
    normalize_font_scale_percent(percent) as f32 / 100.0
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum ThemePreference {
    Dark,
    Light,
    System,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct UiSettings {
    pub language: UiLanguage,
    pub theme: ThemePreference,
    pub font_scale_percent: u16,
}

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            language: UiLanguage::English,
            theme: ThemePreference::System,
            font_scale_percent: DEFAULT_FONT_SCALE_PERCENT,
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
    pub export_preferences: ExportPreferences,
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
            export_preferences: ExportPreferences::default(),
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
    let parsed = serde_json::from_slice::<serde_json::Value>(&bytes)
        .map_err(|error| format!("settings JSON could not be parsed: {error}"));
    let migrated = parsed.and_then(migrate_settings_value);
    match migrated {
        Ok(settings) => LoadedSettings {
            settings,
            warning: None,
        },
        Err(message) => preserve_unreadable_settings(&settings_path, &message),
    }
}

fn migrate_settings_value(mut value: serde_json::Value) -> Result<AppSettings, String> {
    let version = value
        .get("schema_version")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or_default() as u32;
    if version == 2 {
        migrate_v2_settings_value(&mut value)?;
        migrate_v3_settings_value(&mut value)?;
    } else if version == 3 {
        migrate_v3_settings_value(&mut value)?;
    } else if version != SETTINGS_SCHEMA_VERSION {
        return Err("incompatible settings schema version".to_string());
    }
    let mut settings = serde_json::from_value::<AppSettings>(value)
        .map_err(|error| format!("settings JSON could not be parsed: {error}"))?;
    settings.ui.font_scale_percent = normalize_font_scale_percent(settings.ui.font_scale_percent);
    Ok(settings)
}

fn migrate_v2_settings_value(value: &mut serde_json::Value) -> Result<(), String> {
    let object = value
        .as_object_mut()
        .ok_or_else(|| "settings JSON root must be an object".to_string())?;
    object.insert("schema_version".to_string(), serde_json::Value::from(3));
    let embedding = object
        .remove("embedding")
        .unwrap_or_else(|| serde_json::json!({}));
    let write_lrc_files = embedding
        .get("also_write_lrc_sidecar")
        .cloned()
        .unwrap_or_else(|| serde_json::Value::from(true));
    let output_mode = embedding
        .get("output_mode")
        .cloned()
        .unwrap_or_else(|| serde_json::Value::from("EmbedInPlace"));
    let create_backup = embedding
        .get("create_backup_before_in_place_edit")
        .cloned()
        .unwrap_or_else(|| serde_json::Value::from(true));
    let output_directory = embedding
        .get("output_directory")
        .cloned()
        .unwrap_or(serde_json::Value::Null);
    let output_file_name_pattern = embedding
        .get("output_file_name_pattern")
        .cloned()
        .unwrap_or_else(|| serde_json::Value::from("{filename}"));
    object.insert(
        "export_preferences".to_string(),
        serde_json::json!({
            "embed_into_audio": true,
            "audio_embedding_target": output_mode,
            "create_backup_before_in_place_edit": create_backup,
            "write_lrc_files": write_lrc_files,
            "output_directory": output_directory,
            "output_file_name_pattern": output_file_name_pattern,
        }),
    );
    if let Some(profiles) = object
        .get_mut("api_profiles")
        .and_then(serde_json::Value::as_array_mut)
    {
        for profile in profiles {
            let Some(profile_object) = profile.as_object_mut() else {
                continue;
            };
            let encrypted = profile_object
                .remove("store_key_in_keychain")
                .and_then(|value| value.as_bool())
                .unwrap_or(true);
            profile_object.insert(
                "api_key_persistence".to_string(),
                serde_json::Value::from(if encrypted {
                    "Encrypted"
                } else {
                    "SessionOnly"
                }),
            );
        }
    }
    Ok(())
}

fn migrate_v3_settings_value(value: &mut serde_json::Value) -> Result<(), String> {
    let object = value
        .as_object_mut()
        .ok_or_else(|| "settings JSON root must be an object".to_string())?;
    if let Some(ui) = object
        .get_mut("ui")
        .and_then(serde_json::Value::as_object_mut)
    {
        let legacy_scale = ui.remove("font_scale");
        let percent = match legacy_scale.as_ref().and_then(serde_json::Value::as_str) {
            Some("Compact") => 90,
            Some("Large") => 115,
            _ => DEFAULT_FONT_SCALE_PERCENT,
        };
        ui.insert(
            "font_scale_percent".to_string(),
            serde_json::Value::from(percent),
        );
    }
    object.insert(
        "schema_version".to_string(),
        serde_json::Value::from(SETTINGS_SCHEMA_VERSION),
    );
    Ok(())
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
