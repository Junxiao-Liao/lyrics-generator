use crate::text_input::{TextInput, TextInputEvent};
use crate::theme::Theme;
use gpui::{
    actions, div, prelude::*, px, ClipboardItem, Context, Entity, ExternalPaths, FocusHandle,
    Focusable, Render, ScrollHandle, Window,
};
use lyrics_audio::audio_inspection::inspect_audio;
use lyrics_audio::audio_playback::{AudioPlaybackHandle, PlaybackEvent};
use lyrics_audio::audio_preparation::prepare_audio_for_upload;
use lyrics_core::api_provider::{ApiProviderPreset, ApiProviderProfile, AudioModelDescriptor};
use lyrics_core::refinement::{LyricRefinementTurn, RefinementRole};
use lyrics_core::song_metadata::is_supported_audio_path;
use lyrics_core::song_queue::{EmbeddingOutputMode, SongQueueItem, SongQueueStatus};
use lyrics_core::synced_lyrics::{count_lyric_changes, shift_all_timestamps, SyncedLyrics};
use lyrics_runtime::api_keys::{
    environment_variable_names, resolve_api_key, ApiKeySource, ResolvedApiKey,
};
use lyrics_runtime::audio_api::refine_audio_lyrics;
use lyrics_runtime::batch::{embed_finished_lyrics, BatchEvent, BatchRunnerHandle};
use lyrics_runtime::model_testing::{ConnectionTestDetail, ConnectionTestResult};
use lyrics_runtime::updater::AvailableUpdate;
use lyrics_storage::app_paths::{clear_directory_contents, open_in_file_manager, AppPaths};
use lyrics_storage::app_settings::{
    load_settings, save_settings, AppSettings, SettingsLoadWarning,
};
use lyrics_storage::application_log::{append_application_log, redact_application_log_message};
use lyrics_storage::localization::translate;
use lyrics_storage::secret_store::load_profile_api_key;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

actions!(
    lyrics_generator_app,
    [
        ShowWorkspace,
        ShowModelsApi,
        ShowSettings,
        AddSongs,
        GenerateAllLyrics,
        CancelBatch,
        UndoLyricChange,
        RedoLyricChange,
    ]
);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AppTab {
    Workspace,
    ModelsApi,
    Settings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ToastKind {
    Info,
    Success,
    Warning,
    Error,
}

#[derive(Clone, Debug)]
pub(crate) struct Toast {
    pub id: u64,
    pub kind: ToastKind,
    pub message: String,
    pub created_at: Instant,
}

pub(crate) enum BackgroundEvent {
    SongScanFinished {
        items: Vec<SongQueueItem>,
        unsupported_count: usize,
        duplicate_count: usize,
    },
    ModelDiscoveryFinished {
        result: Result<Vec<AudioModelDescriptor>, String>,
    },
    ConnectionTestFinished {
        result: Result<ConnectionTestResult, String>,
    },
    RefinementFinished {
        song_id: Uuid,
        generation: u64,
        cancellation: Arc<AtomicBool>,
        result: Result<SyncedLyrics, String>,
    },
    EmbeddingFinished {
        song_id: Uuid,
        result: Result<(PathBuf, Option<PathBuf>, Option<PathBuf>), String>,
    },
    UpdateCheckFinished {
        result: Result<Option<AvailableUpdate>, String>,
        manual: bool,
    },
    UpdateDownloadProgress {
        downloaded_bytes: u64,
        total_bytes: u64,
    },
    UpdateDownloadFinished {
        result: Result<lyrics_runtime::updater::VerifiedUpdateDownload, String>,
    },
    CacheCleared {
        result: Result<(), String>,
    },
}

pub(crate) struct ApplicationTextInputs {
    pub(crate) api_endpoint_input: Entity<TextInput>,
    pub(crate) api_key_input: Entity<TextInput>,
    pub(crate) model_id_input: Entity<TextInput>,
    pub(crate) model_filter_input: Entity<TextInput>,
    pub(crate) request_timeout_input: Entity<TextInput>,
    pub(crate) refinement_input: Entity<TextInput>,
    pub(crate) lyric_edit_input: Entity<TextInput>,
    pub(crate) lyric_timestamp_input: Entity<TextInput>,
    pub(crate) output_directory_input: Entity<TextInput>,
    pub(crate) output_file_name_pattern_input: Entity<TextInput>,
}

pub struct LyricsGeneratorApp {
    pub(crate) focus_handle: FocusHandle,
    pub(crate) paths: AppPaths,
    pub(crate) settings: AppSettings,
    pub(crate) settings_warning: Option<SettingsLoadWarning>,
    pub(crate) active_tab: AppTab,
    pub(crate) songs: Vec<SongQueueItem>,
    pub(crate) selected_song_id: Option<Uuid>,
    pub(crate) selected_line_index: Option<usize>,
    pub(crate) onboarding_visible: bool,
    pub(crate) active_preset: ApiProviderPreset,
    pub(crate) api_endpoint_input: Entity<TextInput>,
    pub(crate) api_key_input: Entity<TextInput>,
    pub(crate) model_id_input: Entity<TextInput>,
    pub(crate) model_filter_input: Entity<TextInput>,
    pub(crate) request_timeout_input: Entity<TextInput>,
    pub(crate) refinement_input: Entity<TextInput>,
    pub(crate) lyric_edit_input: Entity<TextInput>,
    pub(crate) lyric_timestamp_input: Entity<TextInput>,
    pub(crate) output_directory_input: Entity<TextInput>,
    pub(crate) output_file_name_pattern_input: Entity<TextInput>,
    pub(crate) output_directory_input_invalid: bool,
    pub(crate) output_file_name_pattern_input_invalid: bool,
    pub(crate) profile_keychain_enabled: bool,
    pub(crate) discovered_models: Vec<AudioModelDescriptor>,
    pub(crate) model_discovery_running: bool,
    pub(crate) model_discovery_message: Option<String>,
    pub(crate) connection_test_running: bool,
    pub(crate) connection_test_message: Option<String>,
    pub(crate) background_event_sender: async_channel::Sender<BackgroundEvent>,
    pub(crate) batch_event_sender: async_channel::Sender<BatchEvent>,
    pub(crate) batch_runner: BatchRunnerHandle,
    pub(crate) playback: AudioPlaybackHandle,
    pub(crate) playback_song_id: Option<Uuid>,
    pub(crate) playback_position_milliseconds: u64,
    pub(crate) playback_seek_dragging: bool,
    pub(crate) playback_volume_dragging: bool,
    pub(crate) playback_error: Option<String>,
    pub(crate) playback_volume: f32,
    pub(crate) playback_volume_before_mute: f32,
    pub(crate) lyrics_scroll_handle: ScrollHandle,
    pub(crate) auto_scroll_lyrics: bool,
    pub(crate) last_auto_scrolled_line: Option<usize>,
    pub(crate) activity_popover_open: bool,
    pub(crate) refinement_running: bool,
    pub(crate) refinement_cancelled: Option<Arc<AtomicBool>>,
    pub(crate) refinement_generation: u64,
    pub(crate) refinement_drawer_open: bool,
    pub(crate) embedding_running: bool,
    pub(crate) embedding_tasks_remaining: usize,
    pub(crate) update_notice: Option<String>,
    pub(crate) available_update: Option<AvailableUpdate>,
    pub(crate) update_check_running: bool,
    pub(crate) update_download_running: bool,
    pub(crate) update_download_progress: Option<(u64, u64)>,
    pub(crate) update_download_cancelled: Option<Arc<AtomicBool>>,
    pub(crate) toasts: Vec<Toast>,
    pub(crate) next_toast_id: u64,
}

impl LyricsGeneratorApp {
    pub(crate) fn new(cx: &mut Context<Self>, text_inputs: ApplicationTextInputs) -> Self {
        let ApplicationTextInputs {
            api_endpoint_input,
            api_key_input,
            model_id_input,
            model_filter_input,
            request_timeout_input,
            refinement_input,
            lyric_edit_input,
            lyric_timestamp_input,
            output_directory_input,
            output_file_name_pattern_input,
        } = text_inputs;
        let paths = AppPaths::resolve().expect("application paths must resolve");
        if let Err(error) = paths.ensure_directories() {
            eprintln!("failed to create application directories: {error}");
        }
        let loaded_settings = load_settings(&paths);
        let settings = loaded_settings.settings;
        let initial_playback_volume = settings.playback_volume.clamp(0.0, 1.5);
        let settings_warning = loaded_settings.warning;
        append_application_log(
            &paths,
            "info",
            &format!(
                "application starting; version {}; storage mode {:?}",
                env!("CARGO_PKG_VERSION"),
                paths.storage_mode
            ),
        );
        if let Some(warning) = &settings_warning {
            append_application_log(
                &paths,
                "warning",
                &format!(
                    "settings recovered from a corrupted file: {}",
                    warning.message
                ),
            );
        }
        let active_profile = settings.active_api_profile().cloned();
        let active_preset = active_profile
            .as_ref()
            .map(|profile| profile.preset)
            .unwrap_or(ApiProviderPreset::GoogleGemini);
        let initial_theme = Theme::dark();
        let font_scale = settings.ui.font_scale.multiplier();
        for input in [
            &api_endpoint_input,
            &api_key_input,
            &model_id_input,
            &model_filter_input,
            &request_timeout_input,
            &refinement_input,
            &lyric_edit_input,
            &lyric_timestamp_input,
            &output_directory_input,
            &output_file_name_pattern_input,
        ] {
            input.update(cx, |input, _cx| {
                input.set_theme(initial_theme);
                input.set_font_scale(font_scale);
            });
        }
        if let Some(profile) = &active_profile {
            api_endpoint_input.update(cx, |input, _cx| input.set_content(&profile.base_url));
            model_id_input.update(cx, |input, _cx| {
                input.set_content(&profile.selected_model_id)
            });
            request_timeout_input.update(cx, |input, _cx| {
                input.set_content(&profile.request_timeout_seconds.to_string())
            });
        } else {
            api_endpoint_input.update(cx, |input, _cx| {
                input.set_content(active_preset.default_base_url())
            });
            request_timeout_input.update(cx, |input, _cx| input.set_content("180"));
        }
        if let Some(directory) = &settings.embedding.output_directory {
            output_directory_input.update(cx, |input, _cx| {
                input.set_content(&directory.display().to_string())
            });
        }
        output_file_name_pattern_input.update(cx, |input, _cx| {
            input.set_content(&settings.embedding.output_file_name_pattern)
        });
        let (background_event_sender, background_event_receiver) = async_channel::bounded(256);
        cx.spawn(async move |this, cx| {
            while let Ok(event) = background_event_receiver.recv().await {
                if this
                    .update(cx, |app, cx| app.handle_background_event(event, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        let (batch_event_sender, batch_event_receiver) = async_channel::bounded(256);
        cx.spawn(async move |this, cx| {
            while let Ok(event) = batch_event_receiver.recv().await {
                if this
                    .update(cx, |app, cx| app.handle_batch_event(event, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        let playback = AudioPlaybackHandle::spawn();
        playback.set_volume(initial_playback_volume);
        let playback_events = playback.events.clone();
        cx.spawn(async move |this, cx| {
            while let Ok(event) = playback_events.recv().await {
                if this
                    .update(cx, |app, cx| app.handle_playback_event(event, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        cx.subscribe(&lyric_edit_input, |this, _input, event, cx| match event {
            TextInputEvent::Submitted => {
                this.commit_line_edit(cx);
            }
            TextInputEvent::Cancelled => {
                this.selected_line_index = None;
                cx.notify();
            }
            TextInputEvent::Edited => {}
        })
        .detach();
        cx.subscribe(
            &lyric_timestamp_input,
            |this, _input, event, cx| match event {
                TextInputEvent::Submitted => {
                    this.commit_line_edit(cx);
                }
                TextInputEvent::Cancelled => {
                    this.selected_line_index = None;
                    cx.notify();
                }
                TextInputEvent::Edited => {}
            },
        )
        .detach();
        cx.subscribe(&model_filter_input, |_this, _input, event, cx| {
            if let TextInputEvent::Edited = event {
                cx.notify();
            }
        })
        .detach();
        cx.subscribe(&refinement_input, |this, _input, event, cx| {
            if let TextInputEvent::Submitted = event {
                this.start_refinement(cx)
            }
        })
        .detach();
        cx.subscribe(&output_directory_input, |this, _input, event, cx| {
            if let TextInputEvent::Edited = event {
                this.sync_output_directory_input(cx);
                cx.notify();
            }
        })
        .detach();
        cx.subscribe(
            &output_file_name_pattern_input,
            |this, _input, event, cx| {
                if let TextInputEvent::Edited = event {
                    this.sync_output_file_name_pattern_input(cx);
                    cx.notify();
                }
            },
        )
        .detach();
        let onboarding_visible = active_profile
            .as_ref()
            .map(|profile| !profile_ready_without_session_key(profile))
            .unwrap_or(true);
        let mut app = Self {
            focus_handle: cx.focus_handle().tab_stop(true),
            paths,
            settings,
            settings_warning,
            active_tab: AppTab::Workspace,
            songs: Vec::new(),
            selected_song_id: None,
            selected_line_index: None,
            onboarding_visible,
            active_preset,
            api_endpoint_input,
            api_key_input,
            model_id_input,
            model_filter_input,
            request_timeout_input,
            refinement_input,
            lyric_edit_input,
            lyric_timestamp_input,
            output_directory_input,
            output_file_name_pattern_input,
            output_directory_input_invalid: false,
            output_file_name_pattern_input_invalid: false,
            profile_keychain_enabled: active_profile
                .as_ref()
                .map(|profile| profile.store_key_in_keychain)
                .unwrap_or(true),
            discovered_models: Vec::new(),
            model_discovery_running: false,
            model_discovery_message: None,
            connection_test_running: false,
            connection_test_message: None,
            background_event_sender,
            batch_event_sender,
            batch_runner: BatchRunnerHandle::new(),
            playback,
            playback_song_id: None,
            playback_position_milliseconds: 0,
            playback_seek_dragging: false,
            playback_volume_dragging: false,
            playback_error: None,
            playback_volume: initial_playback_volume,
            playback_volume_before_mute: initial_playback_volume.max(0.05),
            lyrics_scroll_handle: ScrollHandle::new(),
            auto_scroll_lyrics: true,
            last_auto_scrolled_line: None,
            activity_popover_open: false,
            refinement_running: false,
            refinement_cancelled: None,
            refinement_generation: 0,
            refinement_drawer_open: false,
            embedding_running: false,
            embedding_tasks_remaining: 0,
            update_notice: None,
            available_update: None,
            update_check_running: false,
            update_download_running: false,
            update_download_progress: None,
            update_download_cancelled: None,
            toasts: Vec::new(),
            next_toast_id: 1,
        };
        app.apply_input_theme(cx);
        app.apply_input_placeholders(cx);
        if app.settings.updates.check_updates_on_startup {
            app.start_update_check(cx, false);
        }
        app
    }

    pub(crate) fn text(&self, key: &str) -> &'static str {
        translate(key, self.settings.ui.language)
    }

    pub(crate) fn provider_preset_label(&self, preset: ApiProviderPreset) -> &'static str {
        match preset {
            ApiProviderPreset::CustomOpenAiChatAudio => self.text("provider-custom-chat"),
            ApiProviderPreset::CustomOpenAiTranscription => self.text("provider-custom-whisper"),
            _ => preset.label(),
        }
    }

    pub(crate) fn provider_preset_description(&self, preset: ApiProviderPreset) -> &'static str {
        match preset {
            ApiProviderPreset::GoogleGemini => self.text("onboarding-provider-gemini"),
            ApiProviderPreset::OpenRouter => self.text("onboarding-provider-openrouter"),
            ApiProviderPreset::OpenAiChatAudio => self.text("onboarding-provider-openai-chat"),
            ApiProviderPreset::OpenAiTranscription | ApiProviderPreset::GroqTranscription => {
                self.text("onboarding-provider-whisper")
            }
            ApiProviderPreset::CustomOpenAiChatAudio
            | ApiProviderPreset::CustomOpenAiTranscription
            | ApiProviderPreset::CustomGemini => self.text("onboarding-provider-custom"),
        }
    }

    pub(crate) fn theme(&self, window: &Window) -> Theme {
        let mut theme = Theme::resolve(self.settings.ui.theme, window.appearance());
        theme.font_scale = self.settings.ui.font_scale.multiplier();
        theme
    }

    pub(crate) fn toast(
        &mut self,
        kind: ToastKind,
        message: impl Into<String>,
        cx: &mut Context<Self>,
    ) {
        let toast_id = self.next_toast_id;
        self.next_toast_id += 1;
        self.toasts.push(Toast {
            id: toast_id,
            kind,
            message: message.into(),
            created_at: Instant::now(),
        });
        self.toasts.sort_by_key(|toast| toast.created_at);
        if self.toasts.len() > 5 {
            let overflow = self.toasts.len() - 5;
            self.toasts.drain(0..overflow);
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(8)).await;
            let _ = this.update(cx, |app, cx| {
                let old_len = app.toasts.len();
                app.toasts.retain(|toast| toast.id != toast_id);
                if app.toasts.len() != old_len {
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn persist_settings(&mut self, cx: &mut Context<Self>) {
        if let Err(error) = save_settings(&self.paths, &self.settings) {
            self.log_runtime_error(format!("failed to save settings: {error:#}"), cx);
            self.toast(
                ToastKind::Error,
                format!("{}: {error}", self.text("settings-save-failed")),
                cx,
            );
        }
    }

    pub(crate) fn active_profile(&self) -> Option<ApiProviderProfile> {
        self.settings.active_api_profile().cloned()
    }

    pub(crate) fn request_timeout_input_value(&self, cx: &gpui::App) -> Option<u64> {
        self.request_timeout_input
            .read(cx)
            .content()
            .trim()
            .parse::<u64>()
            .ok()
            .filter(|seconds| (5..=3_600).contains(seconds))
    }

    pub(crate) fn editing_profile(&self, cx: &gpui::App) -> ApiProviderProfile {
        let mut profile = self
            .active_profile()
            .filter(|profile| profile.preset == self.active_preset)
            .unwrap_or_else(|| ApiProviderProfile::new(self.active_preset));
        profile.base_url = self
            .api_endpoint_input
            .read(cx)
            .content()
            .trim()
            .to_string();
        profile.selected_model_id = self.model_id_input.read(cx).content().trim().to_string();
        if let Some(timeout_seconds) = self.request_timeout_input_value(cx) {
            profile.request_timeout_seconds = timeout_seconds;
        }
        profile.store_key_in_keychain = self.profile_keychain_enabled;
        profile
    }

    pub(crate) fn resolved_api_key(
        &self,
        profile: &ApiProviderProfile,
        cx: &gpui::App,
    ) -> Option<ResolvedApiKey> {
        let session_key = self.api_key_input.read(cx).content();
        resolve_api_key(profile, Some(session_key.as_str()))
    }

    pub(crate) fn profile_ready_for_generation(
        &self,
        profile: &ApiProviderProfile,
        cx: &gpui::App,
    ) -> bool {
        profile.is_configured()
            && (self.resolved_api_key(profile, cx).is_some()
                || endpoint_allows_missing_api_key(&profile.base_url))
    }

    pub(crate) fn key_source_label(
        &self,
        profile: &ApiProviderProfile,
        cx: &gpui::App,
    ) -> Option<String> {
        self.resolved_api_key(profile, cx)
            .map(|key| match key.source {
                ApiKeySource::Keychain => self.text("key-source-keychain").to_string(),
                ApiKeySource::SessionMemory => self.text("key-source-session").to_string(),
                ApiKeySource::EnvironmentVariable(name) => {
                    format!("{} {name}", self.text("key-source-environment"))
                }
            })
    }

    pub(crate) fn log_runtime_error(&self, message: impl AsRef<str>, cx: &gpui::App) {
        let redacted_message =
            redact_application_log_message(message.as_ref(), &self.application_log_secrets(cx));
        append_application_log(&self.paths, "error", &redacted_message);
    }

    fn application_log_secrets(&self, cx: &gpui::App) -> Vec<String> {
        let mut secrets = Vec::new();
        let session_key = self.api_key_input.read(cx).content().trim().to_string();
        if !session_key.is_empty() {
            secrets.push(session_key);
        }
        secrets.extend(
            self.settings
                .api_profiles
                .iter()
                .filter(|profile| profile.store_key_in_keychain)
                .filter_map(|profile| load_profile_api_key(profile.id).ok().flatten()),
        );
        for preset in ApiProviderPreset::ordered() {
            for variable_name in environment_variable_names(*preset) {
                if let Ok(secret) = std::env::var(variable_name) {
                    let secret = secret.trim().to_string();
                    if !secret.is_empty() {
                        secrets.push(secret);
                    }
                }
            }
        }
        secrets.sort();
        secrets.dedup();
        secrets
    }

    pub(crate) fn show_workspace(
        &mut self,
        _: &ShowWorkspace,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.active_tab = AppTab::Workspace;
        cx.notify();
    }

    pub(crate) fn show_models_api(
        &mut self,
        _: &ShowModelsApi,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.active_tab = AppTab::ModelsApi;
        cx.notify();
    }

    pub(crate) fn show_settings(
        &mut self,
        _: &ShowSettings,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.active_tab = AppTab::Settings;
        cx.notify();
    }

    pub(crate) fn copy_text_to_clipboard(&mut self, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.toast(ToastKind::Success, self.text("lyrics-copied"), cx);
    }

    pub(crate) fn save_text_file(
        &mut self,
        suggested_file_name: String,
        filter_label: String,
        extension: &'static str,
        text: String,
        cx: &mut Context<Self>,
    ) {
        let dialog = rfd::AsyncFileDialog::new()
            .add_filter(filter_label, &[extension])
            .set_file_name(suggested_file_name)
            .save_file();
        cx.spawn(async move |this, cx| {
            if let Some(file) = dialog.await {
                let path = file.path().to_path_buf();
                let result =
                    lyrics_storage::atomic_file::write_bytes_atomically(&path, text.as_bytes())
                        .map_err(|error| format!("{error:#}"));
                let _ = this.update(cx, |app, cx| match result {
                    Ok(()) => {
                        app.toast(ToastKind::Success, app.text("lyrics-saved"), cx);
                    }
                    Err(error) => {
                        app.log_runtime_error(format!("failed to save lyrics export: {error}"), cx);
                        app.toast(
                            ToastKind::Error,
                            format!("{}: {error}", app.text("lyrics-save-failed")),
                            cx,
                        );
                    }
                });
            }
        })
        .detach();
    }

    pub(crate) fn add_dropped_paths(&mut self, paths: Vec<PathBuf>, _cx: &mut Context<Self>) {
        let existing = self
            .songs
            .iter()
            .filter_map(|song| song.source_path.canonicalize().ok())
            .collect::<HashSet<_>>();
        let sender = self.background_event_sender.clone();
        std::thread::spawn(move || {
            let scan = scan_audio_paths(paths, existing);
            let _ = sender.send_blocking(BackgroundEvent::SongScanFinished {
                items: scan.items,
                unsupported_count: scan.unsupported_count,
                duplicate_count: scan.duplicate_count,
            });
        });
    }

    pub(crate) fn open_file_picker(&mut self, cx: &mut Context<Self>) {
        let dialog = rfd::AsyncFileDialog::new()
            .add_filter(
                self.text("audio-file-filter"),
                &[
                    "mp3", "flac", "m4a", "mp4", "ogg", "opus", "wav", "aiff", "aif",
                ],
            )
            .pick_files();
        cx.spawn(async move |this, cx| {
            if let Some(files) = dialog.await {
                let paths = files
                    .iter()
                    .map(|file| file.path().to_path_buf())
                    .collect::<Vec<_>>();
                let _ = this.update(cx, |app, cx| app.add_dropped_paths(paths, cx));
            }
        })
        .detach();
    }

    pub(crate) fn open_folder_picker(&mut self, cx: &mut Context<Self>) {
        let dialog = rfd::AsyncFileDialog::new().pick_folder();
        cx.spawn(async move |this, cx| {
            if let Some(folder) = dialog.await {
                let _ = this.update(cx, |app, cx| {
                    app.add_dropped_paths(vec![folder.path().to_path_buf()], cx)
                });
            }
        })
        .detach();
    }

    pub(crate) fn start_batch_generation(&mut self, cx: &mut Context<Self>) {
        let items = self
            .songs
            .iter()
            .filter(|song| {
                matches!(
                    song.status,
                    SongQueueStatus::Queued
                        | SongQueueStatus::Cancelled
                        | SongQueueStatus::Failed(_)
                )
            })
            .cloned()
            .collect::<Vec<_>>();
        if items.is_empty() {
            self.toast(ToastKind::Info, self.text("no-queued-songs"), cx);
            return;
        }
        self.start_generation_for_items(items, cx);
    }

    pub(crate) fn generate_song(&mut self, song_id: Uuid, cx: &mut Context<Self>) {
        let Some(item) = self.songs.iter().find(|song| song.id == song_id).cloned() else {
            return;
        };
        if matches!(
            item.status,
            SongQueueStatus::PreparingAudio
                | SongQueueStatus::GeneratingLyrics
                | SongQueueStatus::RefiningLyrics
                | SongQueueStatus::Embedding
        ) {
            self.toast(ToastKind::Warning, self.text("batch-already-running"), cx);
            return;
        }
        self.start_generation_for_items(vec![item], cx);
    }

    fn start_generation_for_items(&mut self, items: Vec<SongQueueItem>, cx: &mut Context<Self>) {
        let Some(profile) = self.active_profile() else {
            self.onboarding_visible = true;
            self.toast(ToastKind::Warning, self.text("generate-requires-model"), cx);
            return;
        };
        if !self.profile_ready_for_generation(&profile, cx) {
            self.onboarding_visible = true;
            self.toast(ToastKind::Warning, self.text("generate-requires-model"), cx);
            return;
        }
        if self.batch_runner.is_active() {
            self.toast(ToastKind::Warning, self.text("batch-already-running"), cx);
            return;
        }
        let api_key = self.resolved_api_key(&profile, cx);
        for item in &items {
            if let Some(song) = self.songs.iter_mut().find(|song| song.id == item.id) {
                song.status = SongQueueStatus::Queued;
                song.progress_fraction = 0.0;
            }
        }
        let started = self.batch_runner.start_generation(
            items,
            profile,
            api_key,
            self.settings.max_concurrent_jobs,
            self.paths.temp_audio_dir.clone(),
            self.batch_event_sender.clone(),
        );
        if !started {
            self.toast(ToastKind::Warning, self.text("batch-already-running"), cx);
        }
        cx.notify();
    }

    pub(crate) fn handle_batch_event(&mut self, event: BatchEvent, cx: &mut Context<Self>) {
        match event {
            BatchEvent::JobStatus {
                song_id,
                status,
                message,
                progress_percent,
            } => {
                let failed_file_name =
                    if let Some(song) = self.songs.iter_mut().find(|song| song.id == song_id) {
                        song.status = status.clone();
                        if let Some(percent) = progress_percent {
                            song.progress_fraction = percent as f32 / 100.0;
                        }
                        matches!(status, SongQueueStatus::Failed(_)).then(|| song.file_name.clone())
                    } else {
                        None
                    };
                if let Some(file_name) = failed_file_name {
                    let detail = format!("{}: {message}", file_name);
                    self.log_runtime_error(format!("batch job failed: {detail}"), cx);
                    self.toast(ToastKind::Error, detail, cx);
                }
            }
            BatchEvent::TranscriptionFinished { song_id, lyrics } => {
                if let Some(song) = self.songs.iter_mut().find(|song| song.id == song_id) {
                    if let Some(previous_lyrics) = song.generated_lyrics.clone() {
                        song.undo_history.push(previous_lyrics);
                        song.redo_history.clear();
                    }
                    song.generated_lyrics = Some(lyrics);
                }
            }
            BatchEvent::EmbeddingFinished { song_id, result } => {
                if let Some(song) = self.songs.iter_mut().find(|song| song.id == song_id) {
                    song.status = SongQueueStatus::Embedded;
                    song.last_embedded_path = Some(result.embedded_path.clone());
                    song.last_lrc_path = result.lrc_path.clone();
                }
            }
            BatchEvent::BatchFinished {
                cancelled,
                failed_count,
                completed_count,
                cancelled_count,
            } => {
                let batch_state = if cancelled {
                    self.text("cancelled")
                } else {
                    self.text("batch-finished")
                };
                let message = format!(
                    "{}: {} {} · {} {} · {} {}",
                    batch_state,
                    completed_count,
                    self.text("finished-count"),
                    failed_count,
                    self.text("failed-count"),
                    cancelled_count,
                    self.text("cancelled")
                );
                self.toast(
                    if failed_count == 0 {
                        ToastKind::Success
                    } else {
                        ToastKind::Warning
                    },
                    message,
                    cx,
                );
            }
        }
        cx.notify();
    }

    pub(crate) fn handle_background_event(
        &mut self,
        event: BackgroundEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            BackgroundEvent::SongScanFinished {
                items,
                unsupported_count,
                duplicate_count,
            } => {
                let mut seen_paths = self
                    .songs
                    .iter()
                    .filter_map(|song| song.source_path.canonicalize().ok())
                    .collect::<HashSet<_>>();
                let mut duplicate_count = duplicate_count;
                let items = items
                    .into_iter()
                    .filter(|song| {
                        let canonical = song
                            .source_path
                            .canonicalize()
                            .unwrap_or_else(|_| song.source_path.clone());
                        if seen_paths.insert(canonical) {
                            true
                        } else {
                            duplicate_count += 1;
                            false
                        }
                    })
                    .collect::<Vec<_>>();
                let added = items.len();
                let first_added_song = items.first().map(|song| song.id);
                let should_select_first = self.selected_song_id.is_none();
                self.songs.extend(items);
                if should_select_first {
                    if let Some(first) = first_added_song {
                        self.select_song(first, cx);
                    }
                }
                if added > 0 {
                    let added_label = self.text("added-songs");
                    self.toast(ToastKind::Success, format!("{added_label}: {added}"), cx);
                }
                if unsupported_count > 0 || duplicate_count > 0 {
                    self.toast(
                        ToastKind::Warning,
                        format!(
                            "{}: {} · {}: {}",
                            self.text("unsupported-skipped"),
                            unsupported_count,
                            self.text("already-queued-skipped"),
                            duplicate_count
                        ),
                        cx,
                    );
                }
            }
            BackgroundEvent::ModelDiscoveryFinished { result } => {
                self.model_discovery_running = false;
                match result {
                    Ok(models) => {
                        self.model_discovery_message =
                            Some(format!("{} {}", models.len(), self.text("models-found")));
                        self.discovered_models = models;
                    }
                    Err(error) => {
                        self.discovered_models.clear();
                        self.log_runtime_error(
                            format!("audio model discovery failed: {error}"),
                            cx,
                        );
                        self.model_discovery_message = Some(error);
                    }
                }
            }
            BackgroundEvent::ConnectionTestFinished { result } => {
                self.connection_test_running = false;
                match result {
                    Ok(test) => {
                        let detail = match test.detail {
                            ConnectionTestDetail::ReturnedTimestampedLyrics => {
                                self.text("connection-detail-lyrics")
                            }
                            ConnectionTestDetail::SilentProbeReturnedNoLyrics => {
                                self.text("connection-detail-silent")
                            }
                        };
                        self.connection_test_message = Some(format!(
                            "{} · {} ({:.1}s)",
                            self.text("connection-succeeded"),
                            detail,
                            test.latency.as_secs_f32()
                        ));
                        if self.onboarding_visible {
                            self.onboarding_visible = false;
                        }
                    }
                    Err(error) => {
                        self.log_runtime_error(
                            format!("provider connection test failed: {error}"),
                            cx,
                        );
                        self.connection_test_message = Some(error.clone());
                        self.toast(ToastKind::Error, error, cx);
                    }
                }
            }
            BackgroundEvent::RefinementFinished {
                song_id,
                generation,
                cancellation,
                result,
            } => {
                if generation != self.refinement_generation || cancellation.load(Ordering::Relaxed)
                {
                    cx.notify();
                    return;
                }
                self.refinement_running = false;
                self.refinement_cancelled = None;
                let lines_updated_label = self.text("lines-updated-count");
                let timestamps_shifted_label = self.text("timestamps-shifted-count");
                let applied_refinement_label = self.text("applied-ai-refinement");
                let refined_toast_label = self.text("refined-by-ai");
                match result {
                    Ok(lyrics) => {
                        if let Some(song) = self.songs.iter_mut().find(|song| song.id == song_id) {
                            let existing_lyrics = editable_lyrics(song);
                            let change_counts = existing_lyrics
                                .as_ref()
                                .map(|existing| count_lyric_changes(existing, &lyrics))
                                .unwrap_or_default();
                            let change_summary = format!(
                                "{} {}, {} {}",
                                change_counts.affected_line_count(),
                                lines_updated_label,
                                change_counts.shifted_timestamps,
                                timestamps_shifted_label
                            );
                            let refinement_message =
                                format!("{} — {change_summary}", applied_refinement_label);
                            song.apply_refined_lyrics(lyrics, refinement_message);
                            self.toast(
                                ToastKind::Success,
                                format!("{} — {change_summary}", refined_toast_label),
                                cx,
                            );
                        }
                    }
                    Err(error) => {
                        if let Some(song) = self.songs.iter_mut().find(|song| song.id == song_id) {
                            song.status = SongQueueStatus::ReadyForReview;
                        }
                        self.log_runtime_error(format!("lyric refinement failed: {error}"), cx);
                        self.toast(ToastKind::Error, error, cx);
                    }
                }
            }
            BackgroundEvent::EmbeddingFinished { song_id, result } => {
                self.embedding_tasks_remaining = self.embedding_tasks_remaining.saturating_sub(1);
                self.embedding_running = self.embedding_tasks_remaining > 0;
                match result {
                    Ok((embedded_path, lrc_path, backup_path)) => {
                        if let Some(song) = self.songs.iter_mut().find(|song| song.id == song_id) {
                            song.status = SongQueueStatus::Embedded;
                            song.last_embedded_path = Some(embedded_path.clone());
                            song.last_lrc_path = lrc_path;
                        }
                        let backup_message = backup_path
                            .map(|path| {
                                format!(" · {}: {}", self.text("backup-created"), path.display())
                            })
                            .unwrap_or_default();
                        self.toast(
                            ToastKind::Success,
                            format!(
                                "{}: {}{}",
                                self.text("lyrics-embedded-toast"),
                                embedded_path.display(),
                                backup_message
                            ),
                            cx,
                        );
                    }
                    Err(error) => {
                        if let Some(song) = self.songs.iter_mut().find(|song| song.id == song_id) {
                            song.status = SongQueueStatus::ReadyForReview;
                        }
                        self.log_runtime_error(format!("lyric embedding failed: {error}"), cx);
                        self.toast(ToastKind::Error, error, cx);
                    }
                }
            }
            BackgroundEvent::UpdateCheckFinished { result, manual } => {
                self.update_check_running = false;
                match result {
                    Ok(Some(update)) => {
                        self.update_notice = Some(format!(
                            "{} {}",
                            self.text("update-available"),
                            update.version
                        ));
                        self.available_update = Some(update);
                    }
                    Ok(None) => {
                        self.update_notice = None;
                        self.available_update = None;
                        if manual {
                            self.toast(ToastKind::Info, self.text("no-update-available"), cx);
                        }
                    }
                    Err(error) => {
                        self.log_runtime_error(format!("update check failed: {error}"), cx);
                        if manual {
                            self.toast(
                                ToastKind::Warning,
                                format!("{}: {error}", self.text("check-update-failed")),
                                cx,
                            );
                        }
                    }
                }
            }
            BackgroundEvent::UpdateDownloadProgress {
                downloaded_bytes,
                total_bytes,
            } => {
                self.update_download_progress = Some((downloaded_bytes, total_bytes));
            }
            BackgroundEvent::UpdateDownloadFinished { result } => {
                self.update_download_running = false;
                self.update_download_progress = None;
                self.update_download_cancelled = None;
                match result {
                    Ok(download) => {
                        match lyrics_runtime::updater::install_verified_update(
                            &download,
                            matches!(self.paths.storage_mode, lyrics_storage::app_paths::StorageMode::Portable),
                        ) {
                            Ok(lyrics_runtime::updater::UpdateInstallOutcome::InstallerStarted(path)) => {
                                let should_exit_for_installer = cfg!(target_os = "windows")
                                    && path.extension().and_then(|extension| extension.to_str()) == Some("exe");
                                self.toast(ToastKind::Success, format!("{}: {}", self.text("update-ready"), path.display()), cx);
                                if should_exit_for_installer {
                                    cx.quit();
                                }
                            }
                            Ok(lyrics_runtime::updater::UpdateInstallOutcome::PortableReplacementScheduled { .. }) => {
                                self.toast(ToastKind::Success, self.text("portable-update-scheduled"), cx);
                                cx.quit();
                            }
                            Ok(lyrics_runtime::updater::UpdateInstallOutcome::ManualDownloadReady(path)) => {
                                self.toast(ToastKind::Warning, format!("{} {}", self.text("update-downloaded"), path.display()), cx);
                            }
                            Err(error) => {
                                self.log_runtime_error(format!("update installation failed: {error:#}"), cx);
                                self.toast(ToastKind::Error, format!("{}: {error:#}", self.text("install-failed-fallback")), cx);
                            }
                        }
                    }
                    Err(error) => {
                        self.log_runtime_error(format!("update download failed: {error}"), cx);
                        self.toast(ToastKind::Error, error, cx);
                    }
                }
            }
            BackgroundEvent::CacheCleared { result } => match result {
                Ok(()) => self.toast(ToastKind::Success, self.text("cache-cleared"), cx),
                Err(error) => {
                    self.log_runtime_error(format!("cache clearing failed: {error}"), cx);
                    self.toast(ToastKind::Error, error, cx);
                }
            },
        }
        cx.notify();
    }

    fn scroll_active_lyric_into_view(&mut self) {
        if !self.auto_scroll_lyrics {
            return;
        }
        let Some(song) = self.selected_song() else {
            return;
        };
        if self.playback_song_id != Some(song.id) {
            return;
        }
        let Some(lyrics) = editable_lyrics(song) else {
            return;
        };
        let position = self.playback_position_milliseconds;
        let active_line = lyrics.lines.iter().enumerate().find_map(|(index, line)| {
            let end = line.end_milliseconds.or_else(|| {
                lyrics
                    .lines
                    .get(index + 1)
                    .map(|next| next.start_milliseconds)
            });
            (position >= line.start_milliseconds && end.map(|end| position < end).unwrap_or(true))
                .then_some(index)
        });
        if active_line != self.last_auto_scrolled_line {
            self.last_auto_scrolled_line = active_line;
            if let Some(index) = active_line {
                self.lyrics_scroll_handle.scroll_to_item(index);
            }
        }
    }

    pub(crate) fn seek_playback_to_fraction(
        &mut self,
        duration_milliseconds: u64,
        fraction: f32,
        cx: &mut Context<Self>,
    ) {
        if duration_milliseconds == 0 {
            return;
        }
        let position = (duration_milliseconds as f32 * fraction.clamp(0.0, 1.0)).round() as u64;
        self.seek_playback_to_milliseconds(position, cx);
    }

    pub(crate) fn seek_playback_to_milliseconds(
        &mut self,
        position_milliseconds: u64,
        cx: &mut Context<Self>,
    ) {
        self.playback_position_milliseconds = position_milliseconds;
        self.playback.seek(position_milliseconds);
        cx.notify();
    }

    pub(crate) fn seek_playback_by_milliseconds(
        &mut self,
        offset_milliseconds: i64,
        cx: &mut Context<Self>,
    ) {
        let duration = self
            .selected_song()
            .and_then(|song| song.metadata.duration_milliseconds)
            .unwrap_or(u64::MAX);
        let position = (self.playback_position_milliseconds as i64 + offset_milliseconds)
            .clamp(0, duration as i64) as u64;
        self.seek_playback_to_milliseconds(position, cx);
    }

    pub(crate) fn set_playback_seek_dragging(&mut self, dragging: bool) {
        self.playback_seek_dragging = dragging;
    }

    pub(crate) fn toggle_playback(&mut self, cx: &mut Context<Self>) {
        if self.selected_song_id.is_none() {
            return;
        }
        if self
            .playback
            .is_playing
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            self.playback.pause();
        } else {
            self.playback.play();
        }
        cx.notify();
    }

    pub(crate) fn text_input_focused(&self, window: &Window, cx: &gpui::App) -> bool {
        [
            &self.api_endpoint_input,
            &self.api_key_input,
            &self.model_id_input,
            &self.model_filter_input,
            &self.request_timeout_input,
            &self.refinement_input,
            &self.lyric_edit_input,
            &self.lyric_timestamp_input,
            &self.output_directory_input,
            &self.output_file_name_pattern_input,
        ]
        .iter()
        .any(|input| input.read(cx).has_focus(window))
    }

    pub(crate) fn adjust_playback_volume(&mut self, offset: f32, cx: &mut Context<Self>) {
        self.set_playback_volume_level(self.playback_volume + offset, cx);
        self.persist_settings(cx);
    }

    pub(crate) fn set_playback_volume_level(&mut self, volume: f32, cx: &mut Context<Self>) {
        self.playback_volume = volume.clamp(0.0, 1.5);
        if self.playback_volume > 0.0 {
            self.playback_volume_before_mute = self.playback_volume;
        }
        self.playback.set_volume(self.playback_volume);
        self.settings.playback_volume = self.playback_volume;
        cx.notify();
    }

    pub(crate) fn toggle_playback_mute(&mut self, cx: &mut Context<Self>) {
        let volume = if self.playback_volume > 0.0 {
            self.playback_volume_before_mute = self.playback_volume;
            0.0
        } else {
            self.playback_volume_before_mute.max(0.05)
        };
        self.set_playback_volume_level(volume, cx);
        self.persist_settings(cx);
    }

    pub(crate) fn set_playback_volume_dragging(&mut self, dragging: bool) {
        self.playback_volume_dragging = dragging;
    }

    pub(crate) fn finish_playback_volume_drag(&mut self, cx: &mut Context<Self>) {
        self.playback_volume_dragging = false;
        self.persist_settings(cx);
        cx.notify();
    }

    pub(crate) fn handle_playback_event(&mut self, event: PlaybackEvent, cx: &mut Context<Self>) {
        match event {
            PlaybackEvent::Loaded { .. } => {
                self.playback_error = None;
                self.playback_position_milliseconds = 0;
            }
            PlaybackEvent::Position { milliseconds } => {
                self.playback_position_milliseconds = milliseconds;
                self.scroll_active_lyric_into_view();
            }
            PlaybackEvent::Ended => {
                self.playback_position_milliseconds = 0;
            }
            PlaybackEvent::Error(error) => {
                self.log_runtime_error(format!("audio playback failed: {error}"), cx);
                self.playback_error = Some(error.clone());
                self.toast(ToastKind::Error, error, cx);
            }
        }
        cx.notify();
    }

    pub(crate) fn selected_song(&self) -> Option<&SongQueueItem> {
        self.selected_song_id
            .and_then(|id| self.songs.iter().find(|song| song.id == id))
    }

    pub(crate) fn selected_song_mut(&mut self) -> Option<&mut SongQueueItem> {
        let id = self.selected_song_id?;
        self.songs.iter_mut().find(|song| song.id == id)
    }

    pub(crate) fn select_song(&mut self, song_id: Uuid, cx: &mut Context<Self>) {
        self.selected_song_id = Some(song_id);
        self.selected_line_index = None;
        self.last_auto_scrolled_line = None;
        if self.playback_song_id != Some(song_id) {
            if let Some(song) = self.songs.iter().find(|song| song.id == song_id) {
                self.playback.load(song.source_path.clone());
                self.playback_song_id = Some(song_id);
            }
        }
        self.sync_lyric_edit_inputs(cx);
        cx.notify();
    }

    pub(crate) fn remove_song(&mut self, song_id: Uuid, cx: &mut Context<Self>) {
        self.batch_runner.cancel_song(song_id);
        self.songs.retain(|song| song.id != song_id);
        if self.playback_song_id == Some(song_id) {
            self.playback.stop();
            self.playback_song_id = None;
            self.playback_position_milliseconds = 0;
        }
        let replacement_song = if self.selected_song_id == Some(song_id) {
            self.selected_song_id = None;
            self.selected_line_index = None;
            self.songs.first().map(|song| song.id)
        } else {
            None
        };
        if let Some(replacement_song) = replacement_song {
            self.select_song(replacement_song, cx);
        }
        cx.notify();
    }

    pub(crate) fn start_refinement(&mut self, cx: &mut Context<Self>) {
        if self.refinement_running {
            return;
        }
        let critique = self.refinement_input.read(cx).content().trim().to_string();
        if critique.is_empty() {
            self.toast(ToastKind::Warning, self.text("refinement-empty"), cx);
            return;
        }
        let Some(profile) = self.active_profile() else {
            self.toast(ToastKind::Warning, self.text("generate-requires-model"), cx);
            return;
        };
        if !profile.preset.supports_follow_up_refinement() {
            self.toast(ToastKind::Warning, self.text("follow-up-unsupported"), cx);
            return;
        }
        let Some(song) = self.selected_song().cloned() else {
            self.toast(ToastKind::Warning, self.text("no-song-selected"), cx);
            return;
        };
        let Some(current_lyrics) = editable_lyrics(&song) else {
            self.toast(ToastKind::Warning, self.text("lyrics-empty-hint"), cx);
            return;
        };
        self.refinement_generation += 1;
        let refinement_generation = self.refinement_generation;
        let cancellation = Arc::new(AtomicBool::new(false));
        self.refinement_cancelled = Some(cancellation.clone());
        self.refinement_running = true;
        let refinement_history = song.refinement_history.clone();
        if let Some(song) = self.selected_song_mut() {
            song.status = SongQueueStatus::RefiningLyrics;
            song.refinement_history.push(LyricRefinementTurn {
                role: RefinementRole::User,
                message: critique.clone(),
            });
        }
        let api_key = self.resolved_api_key(&profile, cx);
        let sender = self.background_event_sender.clone();
        let temp_audio_dir = self.paths.temp_audio_dir.clone();
        let song_id = song.id;
        let request_cancellation = cancellation.clone();
        std::thread::spawn(move || {
            let result =
                prepare_audio_for_upload(&song.source_path, profile.protocol, &temp_audio_dir)
                    .map_err(|error| format!("{error:#}"))
                    .and_then(|prepared| {
                        refine_audio_lyrics(
                            &profile,
                            api_key.as_ref(),
                            &prepared,
                            &current_lyrics,
                            &critique,
                            &refinement_history,
                            Some(request_cancellation.as_ref()),
                        )
                        .map_err(|error| format!("{error:#}"))
                    });
            let _ = sender.send_blocking(BackgroundEvent::RefinementFinished {
                song_id,
                generation: refinement_generation,
                cancellation,
                result,
            });
        });
        cx.notify();
    }

    pub(crate) fn cancel_refinement(&mut self, cx: &mut Context<Self>) {
        self.refinement_generation += 1;
        if let Some(cancellation) = &self.refinement_cancelled {
            cancellation.store(true, Ordering::Relaxed);
        }
        self.refinement_running = false;
        if let Some(song) = self.selected_song_mut() {
            if matches!(song.status, SongQueueStatus::RefiningLyrics) {
                song.status = SongQueueStatus::ReadyForReview;
            }
        }
        cx.notify();
    }

    pub(crate) fn embed_song(&mut self, song: SongQueueItem, cx: &mut Context<Self>) {
        self.start_embedding_tasks(vec![song], cx);
    }

    pub(crate) fn embed_all_ready(&mut self, cx: &mut Context<Self>) {
        let songs = self
            .songs
            .iter()
            .filter(|song| {
                matches!(song.status, SongQueueStatus::ReadyForReview)
                    && song.generated_lyrics.is_some()
            })
            .cloned()
            .collect::<Vec<_>>();
        if songs.is_empty() {
            self.toast(ToastKind::Info, self.text("no-reviewed-ready"), cx);
        } else {
            self.start_embedding_tasks(songs, cx);
        }
    }

    fn start_embedding_tasks(&mut self, songs: Vec<SongQueueItem>, cx: &mut Context<Self>) {
        self.sync_output_directory_input(cx);
        self.sync_output_file_name_pattern_input(cx);
        if self.embedding_running {
            self.toast(ToastKind::Warning, self.text("embedding-task-running"), cx);
            return;
        }
        if matches!(
            self.settings.embedding.output_mode,
            EmbeddingOutputMode::WriteCopyToDirectory
        ) {
            if self.settings.embedding.output_directory.is_none() {
                self.toast(ToastKind::Warning, self.text("output-folder-required"), cx);
                return;
            }
            if self.output_file_name_pattern_input_invalid {
                self.toast(
                    ToastKind::Warning,
                    self.text("output-file-name-pattern-invalid"),
                    cx,
                );
                return;
            }
        }
        let songs = songs
            .into_iter()
            .filter(|song| song.generated_lyrics.is_some())
            .collect::<Vec<_>>();
        if songs.is_empty() {
            self.toast(ToastKind::Warning, self.text("lyrics-empty-hint"), cx);
            return;
        }
        self.embedding_running = true;
        self.embedding_tasks_remaining = songs.len();
        for song in &songs {
            if let Some(existing) = self
                .songs
                .iter_mut()
                .find(|existing| existing.id == song.id)
            {
                existing.status = SongQueueStatus::Embedding;
            }
        }
        let preferences = self.settings.embedding.clone();
        let sender = self.background_event_sender.clone();
        std::thread::spawn(move || {
            for song in songs {
                let Some(lyrics) = song.generated_lyrics.clone() else {
                    continue;
                };
                let result =
                    embed_finished_lyrics(&song.source_path, &song.metadata, &lyrics, &preferences)
                        .map(|result| (result.embedded_path, result.lrc_path, result.backup_path))
                        .map_err(|error| format!("{error:#}"));
                let _ = sender.send_blocking(BackgroundEvent::EmbeddingFinished {
                    song_id: song.id,
                    result,
                });
            }
        });
        cx.notify();
    }

    fn sync_output_directory_input(&mut self, cx: &mut Context<Self>) {
        let input_value = self
            .output_directory_input
            .read(cx)
            .content()
            .trim()
            .to_string();
        if input_value.is_empty() {
            self.output_directory_input_invalid = false;
            if self.settings.embedding.output_directory.is_some() {
                self.settings.embedding.output_directory = None;
                self.persist_settings(cx);
            }
            cx.notify();
            return;
        }
        let expanded_input = expand_home_directory_input(&input_value);
        let input_directory = PathBuf::from(expanded_input);
        let invalid = !input_directory.is_absolute()
            || (input_directory.exists() && !input_directory.is_dir());
        self.output_directory_input_invalid = invalid;
        if !invalid && self.settings.embedding.output_directory.as_ref() != Some(&input_directory) {
            self.settings.embedding.output_directory = Some(input_directory);
            self.persist_settings(cx);
        }
        cx.notify();
    }

    fn sync_output_file_name_pattern_input(&mut self, cx: &mut Context<Self>) {
        let input_value = self
            .output_file_name_pattern_input
            .read(cx)
            .content()
            .trim()
            .to_string();
        let invalid =
            !lyrics_core::output_file_naming::output_file_name_pattern_is_valid(&input_value);
        self.output_file_name_pattern_input_invalid = invalid;
        if !invalid && self.settings.embedding.output_file_name_pattern != input_value {
            self.settings.embedding.output_file_name_pattern = input_value;
            self.persist_settings(cx);
        }
        cx.notify();
    }

    pub(crate) fn commit_line_edit(&mut self, cx: &mut Context<Self>) -> bool {
        self.commit_line_edit_inner(cx, true)
    }

    fn commit_line_edit_inner(&mut self, cx: &mut Context<Self>, notify_success: bool) -> bool {
        let Some(line_index) = self.selected_line_index else {
            return false;
        };
        let text = self.lyric_edit_input.read(cx).content();
        let timestamp_input = self.lyric_timestamp_input.read(cx).content();
        let Ok(start_milliseconds) =
            lyrics_core::synced_lyrics::parse_lrc_timestamp(&timestamp_input)
        else {
            self.toast(ToastKind::Warning, self.text("invalid-timestamp"), cx);
            return false;
        };
        if let Some(song) = self.selected_song_mut() {
            if let Some(lyrics) = editable_lyrics(song) {
                if line_index < lyrics.lines.len() {
                    let unchanged = lyrics.lines[line_index].text == text
                        && lyrics.lines[line_index].start_milliseconds == start_milliseconds;
                    if !unchanged {
                        let mut edited = lyrics.clone();
                        edited.lines[line_index].text = text;
                        edited.lines[line_index].start_milliseconds = start_milliseconds;
                        if edited.lines[line_index]
                            .end_milliseconds
                            .is_some_and(|end| end <= start_milliseconds)
                        {
                            edited.lines[line_index].end_milliseconds = None;
                        }
                        song.undo_history.push(lyrics);
                        song.redo_history.clear();
                        song.generated_lyrics = Some(edited);
                        if notify_success {
                            self.toast(ToastKind::Success, self.text("line-updated"), cx);
                        }
                    }
                    cx.notify();
                    return true;
                }
            }
        }
        cx.notify();
        false
    }

    fn sync_lyric_edit_inputs(&mut self, cx: &mut Context<Self>) {
        let line_state = self
            .selected_song()
            .and_then(editable_lyrics)
            .and_then(|lyrics| {
                self.selected_line_index.and_then(|line_index| {
                    lyrics
                        .lines
                        .get(line_index)
                        .map(|line| (line.text.clone(), line.start_milliseconds))
                })
            });
        if let Some((text, start_milliseconds)) = line_state {
            self.lyric_edit_input
                .update(cx, |input, _cx| input.set_content(&text));
            self.lyric_timestamp_input.update(cx, |input, _cx| {
                input.set_content(&lyrics_core::synced_lyrics::format_lrc_timestamp(
                    start_milliseconds,
                ))
            });
        } else {
            self.lyric_edit_input
                .update(cx, |input, _cx| input.set_content(""));
            self.lyric_timestamp_input
                .update(cx, |input, _cx| input.set_content(""));
        }
    }

    pub(crate) fn select_lyric_line(&mut self, line_index: usize, cx: &mut Context<Self>) {
        self.selected_line_index = Some(line_index);
        if let Some(song) = self.selected_song().cloned() {
            if let Some(lyrics) = editable_lyrics(&song) {
                if let Some(line) = lyrics.lines.get(line_index) {
                    let start_milliseconds = line.start_milliseconds;
                    if self.playback_song_id != Some(song.id) {
                        self.playback.load(song.source_path.clone());
                        self.playback_song_id = Some(song.id);
                    }
                    self.playback.seek(start_milliseconds);
                    self.playback.play();
                }
            }
        }
        self.sync_lyric_edit_inputs(cx);
        cx.notify();
    }

    pub(crate) fn shift_selected_line(&mut self, offset_milliseconds: i64, cx: &mut Context<Self>) {
        if self.selected_line_index.is_some() && !self.commit_line_edit_inner(cx, false) {
            return;
        }
        let Some(line_index) = self.selected_line_index else {
            return;
        };
        if let Some(song) = self.selected_song_mut() {
            if let Some(lyrics) = editable_lyrics(song) {
                if line_index < lyrics.lines.len() {
                    let mut edited = lyrics.clone();
                    let line = &mut edited.lines[line_index];
                    line.start_milliseconds = line
                        .start_milliseconds
                        .saturating_add_signed(offset_milliseconds);
                    if let Some(end) = line.end_milliseconds {
                        line.end_milliseconds =
                            Some(end.saturating_add_signed(offset_milliseconds));
                    }
                    song.undo_history.push(lyrics);
                    song.redo_history.clear();
                    song.generated_lyrics = Some(edited);
                }
            }
        }
        self.sync_lyric_edit_inputs(cx);
        cx.notify();
    }

    pub(crate) fn shift_all_lines(&mut self, offset_milliseconds: i64, cx: &mut Context<Self>) {
        if self.selected_line_index.is_some() && !self.commit_line_edit_inner(cx, false) {
            return;
        }
        if let Some(song) = self.selected_song_mut() {
            if let Some(lyrics) = editable_lyrics(song) {
                let edited = shift_all_timestamps(&lyrics, offset_milliseconds);
                song.undo_history.push(lyrics);
                song.redo_history.clear();
                song.generated_lyrics = Some(edited);
            }
        }
        self.sync_lyric_edit_inputs(cx);
        cx.notify();
    }

    pub(crate) fn set_selected_line_to_playback_time(&mut self, cx: &mut Context<Self>) {
        if self.selected_line_index.is_some() && !self.commit_line_edit_inner(cx, false) {
            return;
        }
        let Some(line_index) = self.selected_line_index else {
            return;
        };
        let playback_position = self.playback_position_milliseconds;
        if let Some(song) = self.selected_song_mut() {
            if let Some(lyrics) = editable_lyrics(song) {
                if line_index < lyrics.lines.len() {
                    let mut edited = lyrics.clone();
                    edited.lines[line_index].start_milliseconds = playback_position;
                    song.undo_history.push(lyrics);
                    song.redo_history.clear();
                    song.generated_lyrics = Some(edited);
                }
            }
        }
        self.sync_lyric_edit_inputs(cx);
        cx.notify();
    }

    pub(crate) fn insert_line_below_selection(&mut self, cx: &mut Context<Self>) {
        if self.selected_line_index.is_some() && !self.commit_line_edit_inner(cx, false) {
            return;
        }
        let Some(line_index) = self.selected_line_index else {
            return;
        };
        if let Some(song) = self.selected_song_mut() {
            if let Some(lyrics) = editable_lyrics(song) {
                if line_index < lyrics.lines.len() {
                    let mut edited = lyrics.clone();
                    let current = edited.lines[line_index].clone();
                    let next_start = edited
                        .lines
                        .get(line_index + 1)
                        .map(|line| line.start_milliseconds);
                    let start = current
                        .end_milliseconds
                        .or(next_start)
                        .unwrap_or(current.start_milliseconds + 1000);
                    edited.lines.insert(
                        line_index + 1,
                        lyrics_core::synced_lyrics::SyncedLyricLine {
                            id: Uuid::new_v4(),
                            start_milliseconds: start,
                            end_milliseconds: next_start,
                            text: String::new(),
                        },
                    );
                    song.undo_history.push(lyrics);
                    song.redo_history.clear();
                    song.generated_lyrics = Some(edited);
                    self.selected_line_index = Some(line_index + 1);
                }
            }
        }
        self.sync_lyric_edit_inputs(cx);
        cx.notify();
    }

    pub(crate) fn delete_selected_line(&mut self, cx: &mut Context<Self>) {
        let Some(line_index) = self.selected_line_index else {
            return;
        };
        if let Some(song) = self.selected_song_mut() {
            if let Some(lyrics) = editable_lyrics(song) {
                if line_index < lyrics.lines.len() {
                    let mut edited = lyrics.clone();
                    edited.lines.remove(line_index);
                    song.undo_history.push(lyrics);
                    song.redo_history.clear();
                    song.generated_lyrics = Some(edited);
                    self.selected_line_index = None;
                }
            }
        }
        self.sync_lyric_edit_inputs(cx);
        cx.notify();
    }

    pub(crate) fn undo_lyric_change(&mut self, cx: &mut Context<Self>) {
        if let Some(song) = self.selected_song_mut() {
            if let (Some(current), Some(previous)) =
                (song.generated_lyrics.clone(), song.undo_history.pop())
            {
                song.redo_history.push(current);
                song.generated_lyrics = Some(previous);
            }
        }
        self.sync_lyric_edit_inputs(cx);
        cx.notify();
    }

    pub(crate) fn redo_lyric_change(&mut self, cx: &mut Context<Self>) {
        if let Some(song) = self.selected_song_mut() {
            if let (Some(current), Some(next)) =
                (song.generated_lyrics.clone(), song.redo_history.pop())
            {
                song.undo_history.push(current);
                song.generated_lyrics = Some(next);
            }
        }
        self.sync_lyric_edit_inputs(cx);
        cx.notify();
    }

    pub(crate) fn clear_done_songs(&mut self, cx: &mut Context<Self>) {
        let removable_ids = self
            .songs
            .iter()
            .filter(|song| {
                matches!(
                    song.status,
                    SongQueueStatus::Embedded
                        | SongQueueStatus::Cancelled
                        | SongQueueStatus::Failed(_)
                )
            })
            .map(|song| song.id)
            .collect::<Vec<_>>();
        for song_id in removable_ids {
            self.remove_song(song_id, cx);
        }
        cx.notify();
    }

    pub(crate) fn clear_cache(&mut self, _cx: &mut Context<Self>) {
        let cache_dir = self.paths.cache_dir.clone();
        let sender = self.background_event_sender.clone();
        std::thread::spawn(move || {
            let result = clear_directory_contents(&cache_dir).map_err(|error| format!("{error:#}"));
            let _ = sender.send_blocking(BackgroundEvent::CacheCleared { result });
        });
    }

    pub(crate) fn open_storage_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if let Err(error) = open_in_file_manager(&path) {
            self.log_runtime_error(format!("failed to open file manager: {error}"), cx);
            self.toast(ToastKind::Error, error.to_string(), cx);
        }
    }

    pub(crate) fn open_update_download_folder(&mut self, cx: &mut Context<Self>) {
        let path = self.paths.cache_dir.join("updates");
        let result = std::fs::create_dir_all(&path)
            .map_err(|error| anyhow::anyhow!(error))
            .and_then(|_| open_in_file_manager(&path));
        if let Err(error) = result {
            self.log_runtime_error(
                format!("failed to open update download folder: {error}"),
                cx,
            );
            self.toast(ToastKind::Error, error.to_string(), cx);
        }
    }
}

fn editable_lyrics(
    song: &lyrics_core::song_queue::SongQueueItem,
) -> Option<lyrics_core::synced_lyrics::SyncedLyrics> {
    song.editable_lyrics()
}

struct AudioPathScan {
    items: Vec<SongQueueItem>,
    unsupported_count: usize,
    duplicate_count: usize,
}

fn profile_ready_without_session_key(profile: &ApiProviderProfile) -> bool {
    profile.is_configured()
        && (resolve_api_key(profile, None).is_some()
            || endpoint_allows_missing_api_key(&profile.base_url))
}

fn endpoint_allows_missing_api_key(base_url: &str) -> bool {
    lyrics_runtime::http::normalize_base_url(base_url)
        .map(|url| lyrics_runtime::http::is_loopback_url(&url))
        .unwrap_or(false)
}

fn expand_home_directory_input(input: &str) -> String {
    if input == "~" || input.starts_with("~/") || input.starts_with("~\\") {
        if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
            let suffix = input
                .get(1..)
                .unwrap_or_default()
                .trim_start_matches(['/', '\\']);
            return PathBuf::from(home).join(suffix).display().to_string();
        }
    }
    input.to_string()
}

fn scan_audio_paths(paths: Vec<PathBuf>, existing: HashSet<PathBuf>) -> AudioPathScan {
    let mut candidates = Vec::new();
    collect_audio_paths(paths, &mut candidates);
    candidates.sort();
    candidates.dedup();
    let mut items = Vec::new();
    let mut duplicate_count = 0;
    let mut unsupported_count = 0;
    let mut seen = existing;
    for path in candidates {
        if !is_supported_audio_path(&path) {
            unsupported_count += 1;
            continue;
        }
        let canonical = path.canonicalize().unwrap_or(path.clone());
        if !seen.insert(canonical) {
            duplicate_count += 1;
            continue;
        }
        let item = inspect_audio(&path)
            .map(|inspection| {
                let mut item = SongQueueItem::new(path.clone(), inspection.metadata);
                item.existing_embedded_lyrics = inspection.existing_embedded_lyrics;
                item
            })
            .unwrap_or_else(|_| {
                SongQueueItem::new(
                    path.clone(),
                    lyrics_core::song_metadata::SongMetadata::unknown_for_path(&path),
                )
            });
        items.push(item);
    }
    AudioPathScan {
        items,
        unsupported_count,
        duplicate_count,
    }
}

fn collect_audio_paths(paths: Vec<PathBuf>, output: &mut Vec<PathBuf>) {
    let mut visited_directories = HashSet::new();
    collect_audio_paths_inner(paths, output, &mut visited_directories);
}

fn collect_audio_paths_inner(
    paths: Vec<PathBuf>,
    output: &mut Vec<PathBuf>,
    visited_directories: &mut HashSet<PathBuf>,
) {
    for path in paths {
        if path.is_dir() {
            let canonical = path.canonicalize().unwrap_or_else(|_| path.clone());
            if !visited_directories.insert(canonical) {
                continue;
            }
            if let Ok(entries) = std::fs::read_dir(&path) {
                let children = entries
                    .filter_map(|entry| entry.ok().map(|entry| entry.path()))
                    .collect::<Vec<_>>();
                collect_audio_paths_inner(children, output, visited_directories);
            }
        } else if path.is_file() {
            output.push(path);
        }
    }
}

pub(crate) fn format_duration_milliseconds(milliseconds: u64) -> String {
    let total_seconds = milliseconds / 1000;
    format!("{:02}:{:02}", total_seconds / 60, total_seconds % 60)
}

impl Focusable for LyricsGeneratorApp {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for LyricsGeneratorApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme(window);
        let compact_top_bar = window.viewport_size().width < px(1050.0);
        let onboarding_max_height = (f32::from(window.viewport_size().height) - 40.0).max(360.0);
        let content = match self.active_tab {
            AppTab::Workspace => self.workspace_view(theme, cx),
            AppTab::ModelsApi => self.models_api_view(theme, cx),
            AppTab::Settings => self.settings_view(theme, cx),
        };
        div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(theme.canvas)
            .text_color(theme.text_primary)
            .key_context("LyricsGeneratorApp")
            .track_focus(&self.focus_handle(cx))
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "space"
                    && !event.keystroke.modifiers.modified()
                    && !event.is_held
                    && !this.text_input_focused(window, cx)
                {
                    this.toggle_playback(cx);
                    cx.stop_propagation();
                } else if matches!(event.keystroke.key.as_str(), "left" | "right")
                    && !event.keystroke.modifiers.modified()
                    && !event.is_held
                    && !this.text_input_focused(window, cx)
                {
                    let offset = if event.keystroke.key == "left" {
                        -5_000
                    } else {
                        5_000
                    };
                    this.seek_playback_by_milliseconds(offset, cx);
                    cx.stop_propagation();
                } else if matches!(event.keystroke.key.as_str(), "up" | "down")
                    && event.keystroke.modifiers.secondary(cx)
                    && event.keystroke.modifiers.number_of_modifiers() == 1
                    && !event.is_held
                {
                    let offset = if event.keystroke.key == "up" {
                        0.05
                    } else {
                        -0.05
                    };
                    this.adjust_playback_volume(offset, cx);
                    cx.stop_propagation();
                } else if event.keystroke.key == "escape" && !event.keystroke.modifiers.modified() {
                    if this.activity_popover_open {
                        this.activity_popover_open = false;
                        cx.stop_propagation();
                        cx.notify();
                    } else if this.onboarding_visible {
                        this.onboarding_visible = false;
                        cx.stop_propagation();
                        cx.notify();
                    } else if this.refinement_drawer_open {
                        this.refinement_drawer_open = false;
                        cx.stop_propagation();
                        cx.notify();
                    } else if this.selected_line_index.is_some() {
                        this.selected_line_index = None;
                        cx.stop_propagation();
                        cx.notify();
                    }
                }
            }))
            .on_action(cx.listener(Self::show_workspace))
            .on_action(cx.listener(Self::show_models_api))
            .on_action(cx.listener(Self::show_settings))
            .on_action(cx.listener(|this, _: &AddSongs, _, cx| this.open_file_picker(cx)))
            .on_action(
                cx.listener(|this, _: &GenerateAllLyrics, _, cx| this.start_batch_generation(cx)),
            )
            .on_action(cx.listener(|this, _: &CancelBatch, _, cx| {
                this.batch_runner.cancel_batch();
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &UndoLyricChange, window, cx| {
                if !this.text_input_focused(window, cx) {
                    this.undo_lyric_change(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &RedoLyricChange, window, cx| {
                if !this.text_input_focused(window, cx) {
                    this.redo_lyric_change(cx);
                }
            }))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                this.add_dropped_paths(paths.paths().to_vec(), cx);
            }))
            .child(self.top_bar(theme, compact_top_bar, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex_shrink(1.0)
                    .overflow_hidden()
                    .child(content),
            )
            .children(self.onboarding_overlay(theme, onboarding_max_height, cx))
            .children(self.activity_popover(theme, cx))
            .when(cx.has_active_drag(), |element| {
                element.child(self.file_drop_overlay(theme))
            })
            .children(self.toast_overlay(theme, cx))
    }
}
