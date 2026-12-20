use crate::text_input::{TextInput, TextInputEvent};
use crate::theme::Theme;
use crate::workspace::WorkspaceStep;
use gpui::{
    actions, div, prelude::*, px, ClipboardItem, Context, Entity, ExternalPaths, FocusHandle,
    Focusable, ListState, Render, ScrollHandle, Window,
};
use lyrics_audio::audio_inspection::inspect_audio;
use lyrics_audio::audio_playback::{AudioPlaybackHandle, PlaybackEvent};
use lyrics_audio::audio_preparation::prepare_audio_for_upload;
use lyrics_core::api_provider::{ApiProviderPreset, ApiProviderProfile, AudioModelDescriptor};
use lyrics_core::refinement::{LyricRefinementTurn, RefinementRole};
use lyrics_core::song_metadata::is_supported_audio_path;
use lyrics_core::song_queue::{
    GenerationTranscriptBlock, GenerationTranscriptBlockKind, LanguageScriptHint, SongQueueItem,
    SongQueueStatus,
};
use lyrics_core::synced_lyrics::{
    count_lyric_changes, extract_lrc_payload, parse_lrc, recompute_inferred_line_endings,
    shift_all_timestamps, shift_timestamps_from_index, SyncedLyrics,
};
use lyrics_runtime::api_keys::{environment_variable_names, resolve_api_key, ResolvedApiKey};
use lyrics_runtime::audio_api::{
    refine_audio_lyrics, LyricRefinementRequest, StreamEvent, StreamEventHandler,
};
use lyrics_runtime::batch::{BatchEvent, BatchRunnerHandle};
use lyrics_runtime::model_testing::{ConnectionTestDetail, ConnectionTestResult};
use lyrics_runtime::updater::AvailableUpdate;
use lyrics_storage::app_paths::{clear_directory_contents, open_in_file_manager, AppPaths};
use lyrics_storage::app_settings::{
    font_scale_multiplier, load_settings, normalize_font_scale_percent, save_settings, AppSettings,
    SettingsLoadWarning, DEFAULT_FONT_SCALE_PERCENT, MAX_FONT_SCALE_PERCENT,
    MIN_FONT_SCALE_PERCENT,
};
use lyrics_storage::application_log::{append_application_log, redact_application_log_message};
use lyrics_storage::localization::translate;
use lyrics_storage::secret_store::load_profile_api_key;
use std::collections::{HashMap, HashSet};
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

impl ToastKind {
    pub(crate) fn auto_dismiss_seconds(self) -> u64 {
        match self {
            Self::Info | Self::Success => 4,
            Self::Warning | Self::Error => 8,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Toast {
    pub id: u64,
    pub kind: ToastKind,
    pub message: String,
    pub copy_text: Option<String>,
    pub created_at: Instant,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct FontScaleDragGesture {
    pub rail_left_x: f32,
    pub rail_width: f32,
    pub thumb_radius: f32,
    pub grab_offset: f32,
    pub preview_fraction: f32,
    pub viewport_width: f32,
    pub viewport_height: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GenerationReaderTab {
    Hints,
    ModelOutput,
}

#[derive(Clone)]
pub(crate) enum ReaderScrollbarDragTarget {
    ScrollHandle(ScrollHandle),
    List(ListState),
}

#[derive(Clone)]
pub(crate) struct ReaderScrollbarDragGesture {
    pub scrollbar_id: String,
    pub target: ReaderScrollbarDragTarget,
    pub track_top_y: f32,
    pub track_height: f32,
    pub thumb_height: f32,
    pub grab_offset_y: f32,
}

pub(crate) enum BackgroundEvent {
    SongScanFinished {
        items: Vec<SongQueueItem>,
        unsupported_count: usize,
        duplicate_count: usize,
    },
    StoragePathOpenFinished {
        path: PathBuf,
        result: Result<(), String>,
    },
    ModelDiscoveryFinished {
        result: Result<Vec<AudioModelDescriptor>, String>,
    },
    ConnectionTestFinished {
        result: Result<ConnectionTestResult, String>,
    },
    RefinementStreamChunk {
        song_id: Uuid,
        generation: u64,
        cancellation: Arc<AtomicBool>,
        chunk: String,
    },
    RefinementFinished {
        song_id: Uuid,
        generation: u64,
        cancellation: Arc<AtomicBool>,
        result: Result<SyncedLyrics, String>,
    },
    BatchTimerTick,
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
    pub(crate) song_reference_lyrics_input: Entity<TextInput>,
    pub(crate) lyric_edit_input: Entity<TextInput>,
    pub(crate) lyric_timestamp_input: Entity<TextInput>,
    pub(crate) custom_offset_input: Entity<TextInput>,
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
    pub(crate) workspace_step: WorkspaceStep,
    pub(crate) active_preset: ApiProviderPreset,
    pub(crate) api_endpoint_input: Entity<TextInput>,
    pub(crate) api_key_input: Entity<TextInput>,
    pub(crate) model_id_input: Entity<TextInput>,
    pub(crate) model_filter_input: Entity<TextInput>,
    pub(crate) request_timeout_input: Entity<TextInput>,
    pub(crate) refinement_input: Entity<TextInput>,
    pub(crate) song_reference_lyrics_input: Entity<TextInput>,
    pub(crate) lyric_edit_input: Entity<TextInput>,
    pub(crate) lyric_timestamp_input: Entity<TextInput>,
    pub(crate) custom_offset_input: Entity<TextInput>,
    pub(crate) output_directory_input: Entity<TextInput>,
    pub(crate) output_file_name_pattern_input: Entity<TextInput>,
    pub(crate) output_directory_input_invalid: bool,
    pub(crate) output_file_name_pattern_input_invalid: bool,
    pub(crate) save_api_key_encrypted: bool,
    pub(crate) editing_profile_id: Uuid,
    pub(crate) unsaved_profile_ids: HashMap<ApiProviderPreset, Uuid>,
    pub(crate) session_api_keys: HashMap<Uuid, String>,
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
    pub(crate) generation_transcripts: HashMap<Uuid, Vec<GenerationTranscriptBlock>>,
    pub(crate) generation_reader_tabs: HashMap<Uuid, GenerationReaderTab>,
    pub(crate) generation_output_auto_shown: HashSet<Uuid>,
    pub(crate) generation_hints_scroll_handles: HashMap<Uuid, ScrollHandle>,
    pub(crate) generation_output_list_states: HashMap<Uuid, ListState>,
    pub(crate) reader_scrollbar_drag: Option<ReaderScrollbarDragGesture>,
    pub(crate) auto_scroll_lyrics: bool,
    pub(crate) tap_to_sync_active: bool,
    pub(crate) last_auto_scrolled_line: Option<usize>,
    pub(crate) activity_popover_open: bool,
    pub(crate) refinement_running: bool,
    pub(crate) refinement_cancelled: Option<Arc<AtomicBool>>,
    pub(crate) refinement_generation: u64,
    pub(crate) refinement_drawer_open: bool,
    pub(crate) export_selected_song_ids: HashSet<Uuid>,
    pub(crate) generation_started_at: HashMap<Uuid, Instant>,
    pub(crate) thinking_panel_expanded: bool,
    pub(crate) language_hint_picker_open: bool,
    pub(crate) font_scale_drag_gesture: Option<FontScaleDragGesture>,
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
            song_reference_lyrics_input,
            lyric_edit_input,
            lyric_timestamp_input,
            custom_offset_input,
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
        let font_scale = font_scale_multiplier(settings.ui.font_scale_percent);
        for input in [
            &api_endpoint_input,
            &api_key_input,
            &model_id_input,
            &model_filter_input,
            &request_timeout_input,
            &refinement_input,
            &song_reference_lyrics_input,
            &lyric_edit_input,
            &lyric_timestamp_input,
            &custom_offset_input,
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
        if let Some(directory) = &settings.export_preferences.output_directory {
            output_directory_input.update(cx, |input, _cx| {
                input.set_content(&directory.display().to_string())
            });
        }
        output_file_name_pattern_input.update(cx, |input, _cx| {
            input.set_content(&settings.export_preferences.output_file_name_pattern)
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
        cx.subscribe(&custom_offset_input, |this, _input, event, cx| {
            if let TextInputEvent::Submitted = event {
                this.apply_custom_offset_to_all_lines(cx);
            }
        })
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
        cx.subscribe(&song_reference_lyrics_input, |this, _input, event, cx| {
            if let TextInputEvent::Edited = event {
                let text = normalize_reference_lyrics_text(
                    &this.song_reference_lyrics_input.read(cx).content(),
                );
                if let Some(song) = this.selected_song_mut() {
                    if !song.status.is_actively_generating() {
                        song.generation_hints.reference_lyrics =
                            (!text.trim().is_empty()).then_some(text);
                    }
                }
                cx.notify();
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
        let initial_profile_ready = active_profile
            .as_ref()
            .map(|profile| {
                profile.is_configured()
                    && (resolve_api_key(&paths, profile, None).is_some()
                        || endpoint_allows_missing_api_key(&profile.base_url))
            })
            .unwrap_or(false);
        let editing_profile_id = active_profile
            .as_ref()
            .map(|profile| profile.id)
            .unwrap_or_else(Uuid::new_v4);
        let mut app = Self {
            focus_handle: cx.focus_handle().tab_stop(true),
            paths,
            settings,
            settings_warning,
            active_tab: if initial_profile_ready {
                AppTab::Workspace
            } else {
                AppTab::ModelsApi
            },
            songs: Vec::new(),
            selected_song_id: None,
            selected_line_index: None,
            workspace_step: WorkspaceStep::Import,
            active_preset,
            api_endpoint_input,
            api_key_input,
            model_id_input,
            model_filter_input,
            request_timeout_input,
            refinement_input,
            song_reference_lyrics_input,
            lyric_edit_input,
            lyric_timestamp_input,
            custom_offset_input,
            output_directory_input,
            output_file_name_pattern_input,
            output_directory_input_invalid: false,
            output_file_name_pattern_input_invalid: false,
            save_api_key_encrypted: active_profile
                .as_ref()
                .map(|profile| profile.persists_api_keys())
                .unwrap_or(true),
            editing_profile_id,
            unsaved_profile_ids: HashMap::new(),
            session_api_keys: HashMap::new(),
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
            generation_transcripts: HashMap::new(),
            generation_reader_tabs: HashMap::new(),
            generation_output_auto_shown: HashSet::new(),
            generation_hints_scroll_handles: HashMap::new(),
            generation_output_list_states: HashMap::new(),
            reader_scrollbar_drag: None,
            auto_scroll_lyrics: true,
            tap_to_sync_active: false,
            last_auto_scrolled_line: None,
            activity_popover_open: false,
            refinement_running: false,
            refinement_cancelled: None,
            refinement_generation: 0,
            refinement_drawer_open: false,
            export_selected_song_ids: HashSet::new(),
            generation_started_at: HashMap::new(),
            thinking_panel_expanded: true,
            language_hint_picker_open: false,
            font_scale_drag_gesture: None,
            update_notice: None,
            available_update: None,
            update_check_running: false,
            update_download_running: false,
            update_download_progress: None,
            update_download_cancelled: None,
            toasts: Vec::new(),
            next_toast_id: 1,
        };
        if active_profile.is_none() {
            app.unsaved_profile_ids
                .insert(active_preset, editing_profile_id);
        }
        app.apply_input_theme(cx);
        app.apply_input_placeholders(cx);
        app.refresh_api_key_placeholder(cx);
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
            ApiProviderPreset::GoogleGemini => self.text("provider-description-gemini"),
            ApiProviderPreset::OpenRouter => self.text("provider-description-openrouter"),
            ApiProviderPreset::OpenAiChatAudio => self.text("provider-description-openai-chat"),
            ApiProviderPreset::OpenAiTranscription | ApiProviderPreset::GroqTranscription => {
                self.text("provider-description-whisper")
            }
            ApiProviderPreset::CustomOpenAiChatAudio
            | ApiProviderPreset::CustomOpenAiTranscription
            | ApiProviderPreset::CustomGemini => self.text("provider-description-custom"),
        }
    }

    pub(crate) fn theme(&self, window: &Window) -> Theme {
        let mut theme = Theme::resolve(self.settings.ui.theme, window.appearance());
        theme.font_scale = font_scale_multiplier(self.settings.ui.font_scale_percent);
        theme
    }

    pub(crate) fn toast(
        &mut self,
        kind: ToastKind,
        message: impl Into<String>,
        cx: &mut Context<Self>,
    ) {
        self.toast_with_optional_copy_text(kind, message, None, cx);
    }

    pub(crate) fn toast_with_copy_text(
        &mut self,
        kind: ToastKind,
        message: impl Into<String>,
        copy_text: String,
        cx: &mut Context<Self>,
    ) {
        self.toast_with_optional_copy_text(kind, message, Some(copy_text), cx);
    }

    fn toast_with_optional_copy_text(
        &mut self,
        kind: ToastKind,
        message: impl Into<String>,
        copy_text: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let toast_id = self.next_toast_id;
        self.next_toast_id += 1;
        self.toasts.push(Toast {
            id: toast_id,
            kind,
            message: message.into(),
            copy_text,
            created_at: Instant::now(),
        });
        self.toasts.sort_by_key(|toast| toast.created_at);
        if self.toasts.len() > 5 {
            let overflow = self.toasts.len() - 5;
            self.toasts.drain(0..overflow);
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_secs(kind.auto_dismiss_seconds()))
                .await;
            let _ = this.update(cx, |app, cx| app.dismiss_toast(toast_id, cx));
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn dismiss_toast(&mut self, toast_id: u64, cx: &mut Context<Self>) {
        let old_len = self.toasts.len();
        self.toasts.retain(|toast| toast.id != toast_id);
        if self.toasts.len() != old_len {
            cx.notify();
        }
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
            .filter(|seconds| (15..=3_600).contains(seconds))
    }

    pub(crate) fn editing_profile(&self, cx: &gpui::App) -> ApiProviderProfile {
        let mut profile = self
            .settings
            .api_profiles
            .iter()
            .find(|profile| profile.id == self.editing_profile_id)
            .or_else(|| {
                self.settings
                    .api_profiles
                    .iter()
                    .find(|profile| profile.preset == self.active_preset)
            })
            .cloned()
            .unwrap_or_else(|| {
                let mut profile = ApiProviderProfile::new(self.active_preset);
                profile.id = self.editing_profile_id;
                profile
            });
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
        profile.api_key_persistence = if self.save_api_key_encrypted {
            lyrics_core::api_provider::ApiKeyPersistenceMode::Encrypted
        } else {
            lyrics_core::api_provider::ApiKeyPersistenceMode::SessionOnly
        };
        profile
    }

    pub(crate) fn resolved_api_key(
        &self,
        profile: &ApiProviderProfile,
        cx: &gpui::App,
    ) -> Option<ResolvedApiKey> {
        let input_key = self.api_key_input.read(cx).content().trim().to_string();
        let session_key = if input_key.is_empty() {
            self.session_api_keys.get(&profile.id).cloned()
        } else {
            Some(input_key)
        };
        resolve_api_key(&self.paths, profile, session_key.as_deref())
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
        secrets.extend(self.settings.api_profiles.iter().filter_map(|profile| {
            load_profile_api_key(&self.paths, profile.id)
                .ok()
                .flatten()
                .map(|(secret, _backend)| secret)
        }));
        secrets.extend(self.session_api_keys.values().cloned());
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
        self.workspace_step = WorkspaceStep::Generate;
        self.start_generation_for_items(items, cx);
    }

    pub(crate) fn generate_song(&mut self, song_id: Uuid, cx: &mut Context<Self>) {
        let Some(item) = self.songs.iter().find(|song| song.id == song_id).cloned() else {
            return;
        };
        if matches!(
            item.status,
            SongQueueStatus::PreparingAudio
                | SongQueueStatus::WaitingForModel
                | SongQueueStatus::Thinking
                | SongQueueStatus::StreamingLyrics
                | SongQueueStatus::RefiningLyrics
                | SongQueueStatus::Exporting
        ) {
            self.toast(ToastKind::Warning, self.text("batch-already-running"), cx);
            return;
        }
        self.start_generation_for_items(vec![item], cx);
    }

    fn start_generation_for_items(&mut self, items: Vec<SongQueueItem>, cx: &mut Context<Self>) {
        let Some(profile) = self.active_profile() else {
            self.active_tab = AppTab::ModelsApi;
            self.toast(ToastKind::Warning, self.text("generate-requires-model"), cx);
            return;
        };
        if !profile.is_configured() {
            self.active_tab = AppTab::ModelsApi;
            self.toast(ToastKind::Warning, self.text("generate-requires-model"), cx);
            return;
        }
        if self.resolved_api_key(&profile, cx).is_none()
            && !endpoint_allows_missing_api_key(&profile.base_url)
        {
            self.active_tab = AppTab::ModelsApi;
            self.toast(
                ToastKind::Warning,
                self.text("enter-key-before-generating"),
                cx,
            );
            return;
        }
        if self.batch_runner.is_active() {
            self.toast(ToastKind::Warning, self.text("batch-already-running"), cx);
            return;
        }
        self.language_hint_picker_open = false;
        let api_key = self.resolved_api_key(&profile, cx);
        let first_item_id = items.first().map(|item| item.id);
        for item in &items {
            let list_state = self.generation_output_list_state(item.id);
            if let Some(song) = self.songs.iter_mut().find(|song| song.id == item.id) {
                song.status = SongQueueStatus::Queued;
                self.generation_transcripts.remove(&song.id);
                song.partial_streamed_lyrics.clear();
                song.refinement_streamed_output.clear();
                song.generation_diagnostics = None;
                self.generation_started_at.remove(&song.id);
                self.generation_reader_tabs
                    .insert(song.id, GenerationReaderTab::Hints);
                self.generation_output_auto_shown.remove(&song.id);
                list_state.reset(0);
                list_state.set_follow_mode(gpui::FollowMode::Tail);
                self.thinking_panel_expanded = true;
            }
        }
        self.workspace_step = WorkspaceStep::Generate;
        if let Some(first_item_id) = first_item_id {
            self.select_song(first_item_id, cx);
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
        } else {
            let batch_runner = self.batch_runner.clone();
            let sender = self.background_event_sender.clone();
            std::thread::spawn(move || {
                while batch_runner.is_active() {
                    std::thread::sleep(Duration::from_secs(1));
                    let _ = sender.send_blocking(BackgroundEvent::BatchTimerTick);
                }
            });
        }
        cx.notify();
    }

    pub(crate) fn use_partial_streamed_lyrics(&mut self, song_id: Uuid, cx: &mut Context<Self>) {
        let Some(song) = self.songs.iter_mut().find(|song| song.id == song_id) else {
            return;
        };
        let Some(payload) = extract_lrc_payload(&song.partial_streamed_lyrics) else {
            self.toast(ToastKind::Warning, self.text("lyrics-empty-hint"), cx);
            return;
        };
        match parse_lrc(&payload) {
            Ok(lyrics) if !lyrics.lines.is_empty() => {
                song.replace_lyrics_with_undo(lyrics);
                song.status = SongQueueStatus::ReadyForReview;
                self.export_selected_song_ids.insert(song_id);
                self.toast(ToastKind::Success, self.text("ready-for-review"), cx);
            }
            _ => {
                self.toast(ToastKind::Warning, self.text("lyrics-empty-hint"), cx);
            }
        }
        cx.notify();
    }

    pub(crate) fn selected_song_hints_editable(&self) -> bool {
        self.selected_song()
            .is_some_and(|song| !song.status.is_actively_generating())
    }

    pub(crate) fn toggle_selected_track_metadata_hint(&mut self, cx: &mut Context<Self>) {
        if let Some(song) = self.selected_song_mut() {
            if !song.status.is_actively_generating() {
                song.generation_hints.include_track_metadata =
                    !song.generation_hints.include_track_metadata;
            }
        }
        cx.notify();
    }

    pub(crate) fn set_selected_language_hint(
        &mut self,
        hint: LanguageScriptHint,
        cx: &mut Context<Self>,
    ) {
        if let Some(song) = self.selected_song_mut() {
            if !song.status.is_actively_generating() {
                song.generation_hints.language_hint = hint;
                self.language_hint_picker_open = false;
            }
        }
        cx.notify();
    }

    pub(crate) fn set_selected_timestamp_alignment_mode(
        &mut self,
        mode: lyrics_core::song_queue::TimestampAlignmentMode,
        cx: &mut Context<Self>,
    ) {
        if let Some(song) = self.selected_song_mut() {
            if !song.status.is_actively_generating() {
                song.generation_hints.timestamp_alignment_mode = mode;
            }
        }
        cx.notify();
    }

    pub(crate) fn toggle_selected_snap_timestamps_to_onsets(&mut self, cx: &mut Context<Self>) {
        if let Some(song) = self.selected_song_mut() {
            if !song.status.is_actively_generating() {
                song.generation_hints.snap_timestamps_to_onsets =
                    !song.generation_hints.snap_timestamps_to_onsets;
            }
        }
        cx.notify();
    }

    pub(crate) fn load_reference_lyrics_file(&mut self, cx: &mut Context<Self>) {
        let Some(song_id) = self.selected_song_id else {
            return;
        };
        if !self.selected_song_hints_editable() {
            return;
        }
        let filter_label = self.text("reference-lyrics");
        let dialog = rfd::AsyncFileDialog::new()
            .add_filter(filter_label, &["txt", "lrc"])
            .pick_file();
        cx.spawn(async move |this, cx| {
            if let Some(file) = dialog.await {
                let result =
                    std::fs::read_to_string(file.path()).map_err(|error| format!("{error:#}"));
                let _ = this.update(cx, |app, cx| match result {
                    Ok(text) => {
                        let text = normalize_reference_lyrics_text(&text);
                        if let Some(song) = app.songs.iter_mut().find(|song| song.id == song_id) {
                            if !song.status.is_actively_generating() {
                                song.generation_hints.reference_lyrics =
                                    (!text.is_empty()).then_some(text);
                            }
                        }
                        app.sync_reference_lyrics_input(cx);
                        cx.notify();
                    }
                    Err(error) => {
                        app.log_runtime_error(
                            format!("failed to load reference lyrics: {error}"),
                            cx,
                        );
                        app.toast(ToastKind::Error, error, cx);
                    }
                });
            }
        })
        .detach();
    }

    pub(crate) fn clear_reference_lyrics(&mut self, cx: &mut Context<Self>) {
        if let Some(song) = self.selected_song_mut() {
            if !song.status.is_actively_generating() {
                song.generation_hints.reference_lyrics = None;
            }
        }
        self.sync_reference_lyrics_input(cx);
        cx.notify();
    }

    pub(crate) fn handle_batch_event(&mut self, event: BatchEvent, cx: &mut Context<Self>) {
        match event {
            BatchEvent::JobStatus {
                song_id,
                status,
                message,
            } => {
                if matches!(
                    status,
                    SongQueueStatus::PreparingAudio
                        | SongQueueStatus::WaitingForModel
                        | SongQueueStatus::Thinking
                        | SongQueueStatus::StreamingLyrics
                ) && self.selected_song_id == Some(song_id)
                    && !self.generation_output_auto_shown.contains(&song_id)
                {
                    self.generation_reader_tabs
                        .insert(song_id, GenerationReaderTab::ModelOutput);
                    self.generation_output_auto_shown.insert(song_id);
                }
                let failed_file_name =
                    if let Some(song) = self.songs.iter_mut().find(|song| song.id == song_id) {
                        if matches!(
                            status,
                            SongQueueStatus::PreparingAudio
                                | SongQueueStatus::WaitingForModel
                                | SongQueueStatus::Thinking
                                | SongQueueStatus::StreamingLyrics
                                | SongQueueStatus::Exporting
                        ) {
                            self.generation_started_at
                                .entry(song_id)
                                .or_insert_with(Instant::now);
                        } else {
                            self.generation_started_at.remove(&song_id);
                        }
                        song.status = status.clone();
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
            BatchEvent::GenerationTranscriptChunk {
                song_id,
                clip_index,
                kind,
                reasoning_summary,
                chunk,
            } => {
                if self.songs.iter().any(|song| song.id == song_id) {
                    let list_state = self.generation_output_list_state(song_id);
                    let mut remaining_chunk = chunk.as_str();
                    while !remaining_chunk.is_empty() {
                        let mut slice_end = remaining_chunk
                            .len()
                            .min(GENERATION_TRANSCRIPT_EVENT_SLICE_BYTES);
                        while !remaining_chunk.is_char_boundary(slice_end) {
                            slice_end -= 1;
                        }
                        let (transcript_slice, rest) = remaining_chunk.split_at(slice_end);
                        remaining_chunk = rest;
                        let mutation = append_generation_transcript_chunk(
                            self.generation_transcripts.entry(song_id).or_default(),
                            clip_index,
                            kind,
                            reasoning_summary,
                            transcript_slice,
                        );
                        match mutation {
                            GenerationTranscriptAppend::AppendedToBlock { index } => {
                                list_state.remeasure_items(index..index + 1);
                            }
                            GenerationTranscriptAppend::NewBlock { index } => {
                                list_state.splice(index..index, 1);
                            }
                        }
                    }
                }
            }
            BatchEvent::PartialLyricsDelta { song_id, chunk } => {
                if let Some(song) = self.songs.iter_mut().find(|song| song.id == song_id) {
                    song.partial_streamed_lyrics.push_str(&chunk);
                }
            }
            BatchEvent::PartialLyricsSnapshot { song_id, text } => {
                if let Some(song) = self.songs.iter_mut().find(|song| song.id == song_id) {
                    song.partial_streamed_lyrics = text;
                }
            }
            BatchEvent::GenerationDiagnosticsUpdated {
                song_id,
                diagnostics,
            } => {
                if let Some(song) = self.songs.iter_mut().find(|song| song.id == song_id) {
                    song.generation_diagnostics = Some(diagnostics);
                }
            }
            BatchEvent::TranscriptionFinished { song_id, lyrics } => {
                if let Some(song) = self.songs.iter_mut().find(|song| song.id == song_id) {
                    if let Some(previous_lyrics) = song.generated_lyrics.clone() {
                        song.undo_history.push(previous_lyrics);
                        song.redo_history.clear();
                    }
                    song.generated_lyrics = Some(lyrics);
                    self.export_selected_song_ids.insert(song_id);
                }
            }
            BatchEvent::ExportFinished { song_id, result } => {
                if let Some(song) = self.songs.iter_mut().find(|song| song.id == song_id) {
                    song.last_embedded_path = result.embedded_audio_path.clone();
                    song.last_lrc_path = result.lrc_path.clone();
                }
            }
            BatchEvent::BatchFinished {
                cancelled,
                failed_count,
                completed_count,
                cancelled_count,
            } => {
                self.generation_started_at.clear();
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
        self.sync_reference_lyrics_input(cx);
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
                for song in &items {
                    if song.editable_lyrics().is_some() {
                        self.export_selected_song_ids.insert(song.id);
                    }
                }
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
            BackgroundEvent::StoragePathOpenFinished { path, result } => {
                if let Err(error) = result {
                    self.log_runtime_error(
                        format!("failed to open {}: {error}", path.display()),
                        cx,
                    );
                    self.toast_with_copy_text(
                        ToastKind::Error,
                        format!(
                            "{}: {} — {error}",
                            self.text("open-folder-failed"),
                            path.display()
                        ),
                        path.display().to_string(),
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
            BackgroundEvent::RefinementStreamChunk {
                song_id,
                generation,
                cancellation,
                chunk,
            } => {
                if generation == self.refinement_generation && !cancellation.load(Ordering::Relaxed)
                {
                    if let Some(song) = self.songs.iter_mut().find(|song| song.id == song_id) {
                        song.refinement_streamed_output.push_str(&chunk);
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
            BackgroundEvent::BatchTimerTick => {}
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
            &self.song_reference_lyrics_input,
            &self.lyric_edit_input,
            &self.lyric_timestamp_input,
            &self.custom_offset_input,
            &self.output_directory_input,
            &self.output_file_name_pattern_input,
        ]
        .iter()
        .any(|input| input.read(cx).has_focus(window))
    }

    pub(crate) fn font_scale_percent_from_fraction(fraction: f32) -> u16 {
        let percent = MIN_FONT_SCALE_PERCENT as f32
            + fraction.clamp(0.0, 1.0) * (MAX_FONT_SCALE_PERCENT - MIN_FONT_SCALE_PERCENT) as f32;
        normalize_font_scale_percent(percent.round() as u16)
    }

    pub(crate) fn set_font_scale_percent(
        &mut self,
        percent: u16,
        persist: bool,
        cx: &mut Context<Self>,
    ) {
        let percent = normalize_font_scale_percent(percent);
        if self.settings.ui.font_scale_percent != percent {
            self.settings.ui.font_scale_percent = percent;
            self.apply_input_theme(cx);
            for list_state in self.generation_output_list_states.values() {
                list_state.remeasure();
            }
            if persist {
                self.persist_settings(cx);
            }
            cx.notify();
        }
    }

    pub(crate) fn reset_font_scale_percent(&mut self, cx: &mut Context<Self>) {
        self.font_scale_drag_gesture = None;
        self.set_font_scale_percent(DEFAULT_FONT_SCALE_PERCENT, true, cx);
    }

    pub(crate) fn font_scale_fraction_for_gesture(
        gesture: &FontScaleDragGesture,
        pointer_x: f32,
    ) -> Option<f32> {
        let start = gesture.rail_left_x + gesture.thumb_radius;
        let travel = gesture.rail_width - gesture.thumb_radius * 2.0;
        (travel > 0.0).then(|| ((pointer_x - gesture.grab_offset - start) / travel).clamp(0.0, 1.0))
    }

    pub(crate) fn update_font_scale_drag_preview(
        &mut self,
        pointer_x: f32,
        cx: &mut Context<Self>,
    ) {
        if let Some(mut gesture) = self.font_scale_drag_gesture {
            if let Some(fraction) = Self::font_scale_fraction_for_gesture(&gesture, pointer_x) {
                gesture.preview_fraction = fraction;
                self.font_scale_drag_gesture = Some(gesture);
                cx.notify();
            }
        }
    }

    pub(crate) fn finish_font_scale_drag(&mut self, pointer_x: f32, cx: &mut Context<Self>) {
        let Some(gesture) = self.font_scale_drag_gesture.take() else {
            return;
        };
        let fraction = Self::font_scale_fraction_for_gesture(&gesture, pointer_x)
            .unwrap_or(gesture.preview_fraction);
        let percent = Self::font_scale_percent_from_fraction(fraction);
        if percent != self.settings.ui.font_scale_percent {
            self.set_font_scale_percent(percent, true, cx);
        } else {
            cx.notify();
        }
    }

    pub(crate) fn cancel_font_scale_drag(&mut self, cx: &mut Context<Self>) {
        if self.font_scale_drag_gesture.take().is_some() {
            cx.notify();
        }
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

    pub(crate) fn generation_hints_scroll_handle(&mut self, song_id: Uuid) -> ScrollHandle {
        self.generation_hints_scroll_handles
            .entry(song_id)
            .or_default()
            .clone()
    }

    pub(crate) fn generation_output_list_state(&mut self, song_id: Uuid) -> ListState {
        self.generation_output_list_states
            .entry(song_id)
            .or_insert_with(|| {
                let state = ListState::new(0, gpui::ListAlignment::Top, px(600.0));
                state.set_follow_mode(gpui::FollowMode::Tail);
                state
            })
            .clone()
    }

    pub(crate) fn select_song(&mut self, song_id: Uuid, cx: &mut Context<Self>) {
        self.selected_song_id = Some(song_id);
        self.selected_line_index = None;
        self.tap_to_sync_active = false;
        self.last_auto_scrolled_line = None;
        if self.playback_song_id != Some(song_id) {
            if let Some(song) = self.songs.iter().find(|song| song.id == song_id) {
                self.playback.load(song.source_path.clone());
                self.playback_song_id = Some(song_id);
            }
        }
        self.language_hint_picker_open = false;
        self.sync_reference_lyrics_input(cx);
        self.sync_lyric_edit_inputs(cx);
        cx.notify();
    }

    pub(crate) fn remove_song(&mut self, song_id: Uuid, cx: &mut Context<Self>) {
        self.batch_runner.cancel_song(song_id);
        self.songs.retain(|song| song.id != song_id);
        self.export_selected_song_ids.remove(&song_id);
        self.generation_started_at.remove(&song_id);
        self.generation_transcripts.remove(&song_id);
        self.generation_reader_tabs.remove(&song_id);
        self.generation_output_auto_shown.remove(&song_id);
        self.generation_hints_scroll_handles.remove(&song_id);
        self.generation_output_list_states.remove(&song_id);
        if self.songs.is_empty() {
            self.workspace_step = WorkspaceStep::Import;
        }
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
        let Some((
            song_id,
            source_path,
            generation_hints,
            metadata,
            current_lyrics,
            refinement_history,
        )) = self.selected_song().map(|song| {
            (
                song.id,
                song.source_path.clone(),
                song.generation_hints.clone(),
                song.metadata.clone(),
                editable_lyrics(song),
                song.refinement_history.clone(),
            )
        })
        else {
            self.toast(ToastKind::Warning, self.text("no-song-selected"), cx);
            return;
        };
        let Some(current_lyrics) = current_lyrics else {
            self.toast(ToastKind::Warning, self.text("lyrics-empty-hint"), cx);
            return;
        };
        self.refinement_generation += 1;
        let refinement_generation = self.refinement_generation;
        let cancellation = Arc::new(AtomicBool::new(false));
        self.refinement_cancelled = Some(cancellation.clone());
        self.refinement_running = true;
        if let Some(song) = self.songs.iter_mut().find(|song| song.id == song_id) {
            song.status = SongQueueStatus::RefiningLyrics;
            song.refinement_streamed_output.clear();
            song.refinement_history.push(LyricRefinementTurn {
                role: RefinementRole::User,
                message: critique.clone(),
            });
        }
        let api_key = self.resolved_api_key(&profile, cx);
        let sender = self.background_event_sender.clone();
        let temp_audio_dir = self.paths.temp_audio_dir.clone();
        let request_cancellation = cancellation.clone();
        std::thread::spawn(move || {
            let result = prepare_audio_for_upload(&source_path, profile.protocol, &temp_audio_dir)
                .map_err(|error| format!("{error:#}"))
                .and_then(|prepared| {
                    let stream_sender = sender.clone();
                    let stream_cancellation = request_cancellation.clone();
                    let mut buffered_chunk = String::new();
                    let mut last_flush = Instant::now();
                    let result = {
                        let mut chunk_callback = |event: StreamEvent<'_>| {
                            let StreamEvent::PartialLyricsDelta(chunk) = event else {
                                return;
                            };
                            buffered_chunk.push_str(chunk);
                            if buffered_chunk.len() >= 256
                                || buffered_chunk.contains('\n')
                                || last_flush.elapsed() >= Duration::from_millis(40)
                            {
                                let chunk = std::mem::take(&mut buffered_chunk);
                                last_flush = Instant::now();
                                let _ = stream_sender.send_blocking(
                                    BackgroundEvent::RefinementStreamChunk {
                                        song_id,
                                        generation: refinement_generation,
                                        cancellation: stream_cancellation.clone(),
                                        chunk,
                                    },
                                );
                            }
                        };
                        let chunk_callback: &mut StreamEventHandler<'_> = &mut chunk_callback;
                        refine_audio_lyrics(
                            &profile,
                            api_key.as_ref(),
                            LyricRefinementRequest {
                                prepared_audio: &prepared,
                                current_lyrics: &current_lyrics,
                                critique: &critique,
                                refinement_history: &refinement_history,
                                generation_hints: Some(&generation_hints),
                                metadata: Some(&metadata),
                            },
                            Some(request_cancellation.as_ref()),
                            Some(chunk_callback),
                        )
                        .map_err(|error| format!("{error:#}"))
                    };
                    if !buffered_chunk.is_empty() {
                        let _ =
                            stream_sender.send_blocking(BackgroundEvent::RefinementStreamChunk {
                                song_id,
                                generation: refinement_generation,
                                cancellation: stream_cancellation,
                                chunk: buffered_chunk,
                            });
                    }
                    result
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

    pub(crate) fn export_selected_songs(&mut self, cx: &mut Context<Self>) {
        let songs = self
            .songs
            .iter()
            .filter(|song| self.export_selected_song_ids.contains(&song.id))
            .cloned()
            .collect::<Vec<_>>();
        if songs.is_empty() {
            self.toast(ToastKind::Info, self.text("no-reviewed-ready"), cx);
        } else {
            self.start_export_tasks(songs, cx);
        }
    }

    fn start_export_tasks(&mut self, songs: Vec<SongQueueItem>, cx: &mut Context<Self>) {
        self.sync_output_directory_input(cx);
        self.sync_output_file_name_pattern_input(cx);
        if self.batch_runner.is_active() {
            self.toast(ToastKind::Warning, self.text("batch-already-running"), cx);
            return;
        }
        if self.output_directory_input_invalid {
            self.toast(
                ToastKind::Warning,
                self.text("output-directory-invalid"),
                cx,
            );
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
        let preferences = self.settings.export_preferences.clone();
        if let Err(message) = preferences.validate() {
            self.toast(ToastKind::Warning, message, cx);
            return;
        }
        let songs = songs
            .into_iter()
            .filter(|song| song.editable_lyrics().is_some())
            .collect::<Vec<_>>();
        if songs.is_empty() {
            self.toast(ToastKind::Warning, self.text("lyrics-empty-hint"), cx);
            return;
        }
        let started =
            self.batch_runner
                .start_export(songs, preferences, self.batch_event_sender.clone());
        if !started {
            self.toast(ToastKind::Warning, self.text("batch-already-running"), cx);
        }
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
            if self.settings.export_preferences.output_directory.is_some() {
                self.settings.export_preferences.output_directory = None;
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
        if !invalid
            && self.settings.export_preferences.output_directory.as_ref() != Some(&input_directory)
        {
            self.settings.export_preferences.output_directory = Some(input_directory);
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
        if !invalid && self.settings.export_preferences.output_file_name_pattern != input_value {
            self.settings.export_preferences.output_file_name_pattern = input_value;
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

    pub(crate) fn sync_reference_lyrics_input(&mut self, cx: &mut Context<Self>) {
        let (content, read_only) = self
            .selected_song()
            .map(|song| {
                (
                    song.generation_hints
                        .reference_lyrics
                        .as_deref()
                        .unwrap_or(""),
                    song.status.is_actively_generating(),
                )
            })
            .unwrap_or(("", false));
        self.song_reference_lyrics_input.update(cx, |input, _cx| {
            if input.content_text() != content {
                input.set_content(content);
            }
            input.set_read_only(read_only);
        });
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
        let playback_target = self.selected_song().and_then(|song| {
            editable_lyrics(song).and_then(|lyrics| {
                lyrics
                    .lines
                    .get(line_index)
                    .map(|line| (song.id, song.source_path.clone(), line.start_milliseconds))
            })
        });
        if let Some((song_id, source_path, start_milliseconds)) = playback_target {
            if self.playback_song_id != Some(song_id) {
                self.playback.load(source_path);
                self.playback_song_id = Some(song_id);
            }
            self.playback.seek(start_milliseconds);
            self.playback.play();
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

    pub(crate) fn shift_lines_from_selected(
        &mut self,
        offset_milliseconds: i64,
        cx: &mut Context<Self>,
    ) {
        if self.selected_line_index.is_some() && !self.commit_line_edit_inner(cx, false) {
            return;
        }
        let Some(line_index) = self.selected_line_index else {
            return;
        };
        if let Some(song) = self.selected_song_mut() {
            if let Some(lyrics) = editable_lyrics(song) {
                if line_index < lyrics.lines.len() {
                    let edited =
                        shift_timestamps_from_index(&lyrics, line_index, offset_milliseconds);
                    song.undo_history.push(lyrics);
                    song.redo_history.clear();
                    song.generated_lyrics = Some(edited);
                }
            }
        }
        self.sync_lyric_edit_inputs(cx);
        cx.notify();
    }

    pub(crate) fn apply_custom_offset_to_all_lines(&mut self, cx: &mut Context<Self>) {
        let Some(offset) = self.read_custom_offset_input(cx) else {
            return;
        };
        self.shift_all_lines(offset, cx);
    }

    pub(crate) fn apply_custom_offset_from_selected_line(&mut self, cx: &mut Context<Self>) {
        let Some(offset) = self.read_custom_offset_input(cx) else {
            return;
        };
        self.shift_lines_from_selected(offset, cx);
    }

    fn read_custom_offset_input(&mut self, cx: &mut Context<Self>) -> Option<i64> {
        let input = self.custom_offset_input.read(cx).content();
        let offset = parse_custom_offset_milliseconds(&input);
        if offset.is_none() {
            self.toast(ToastKind::Warning, self.text("invalid-custom-offset"), cx);
        }
        offset
    }

    pub(crate) fn toggle_tap_to_sync(&mut self, cx: &mut Context<Self>) {
        if self.tap_to_sync_active {
            self.tap_to_sync_active = false;
            cx.notify();
            return;
        }
        let line_count = self
            .selected_song()
            .and_then(editable_lyrics)
            .map(|lyrics| lyrics.lines.len())
            .unwrap_or(0);
        if line_count == 0 {
            return;
        }
        if self
            .selected_line_index
            .is_none_or(|line_index| line_index >= line_count)
        {
            self.selected_line_index = Some(0);
        }
        self.tap_to_sync_active = true;
        if let Some(line_index) = self.selected_line_index {
            self.lyrics_scroll_handle.scroll_to_item(line_index);
        }
        self.sync_lyric_edit_inputs(cx);
        cx.notify();
    }

    pub(crate) fn stamp_tap_to_sync_line(&mut self, cx: &mut Context<Self>) {
        if !self.tap_to_sync_active {
            self.toggle_tap_to_sync(cx);
            return;
        }
        if self.selected_line_index.is_none() {
            self.selected_line_index = Some(0);
        }
        if self.selected_line_index.is_some() && !self.commit_line_edit_inner(cx, false) {
            return;
        }
        let Some(line_index) = self.selected_line_index else {
            return;
        };
        let playback_position = self.playback_position_milliseconds;
        let mut advanced_line_index = None;
        let mut finished_final_line = false;
        if let Some(song) = self.selected_song_mut() {
            if let Some(lyrics) = editable_lyrics(song) {
                if line_index < lyrics.lines.len() {
                    let mut edited = lyrics.clone();
                    edited.lines[line_index].start_milliseconds = playback_position;
                    if let Some(previous_line) = line_index
                        .checked_sub(1)
                        .and_then(|previous_index| edited.lines.get_mut(previous_index))
                    {
                        previous_line.end_milliseconds = Some(playback_position);
                    }
                    recompute_inferred_line_endings(&mut edited.lines);
                    song.undo_history.push(lyrics);
                    song.redo_history.clear();
                    song.generated_lyrics = Some(edited);
                    if line_index + 1 < song_line_count(song) {
                        advanced_line_index = Some(line_index + 1);
                    } else {
                        finished_final_line = true;
                    }
                }
            }
        }
        if let Some(next_line_index) = advanced_line_index {
            self.selected_line_index = Some(next_line_index);
            self.lyrics_scroll_handle.scroll_to_item(next_line_index);
        }
        if finished_final_line {
            self.tap_to_sync_active = false;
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

    pub(crate) fn clear_all_songs(&mut self, cx: &mut Context<Self>) {
        self.batch_runner.cancel_batch();
        let song_ids = self.songs.iter().map(|song| song.id).collect::<Vec<_>>();
        for song_id in song_ids {
            self.remove_song(song_id, cx);
        }
        self.workspace_step = WorkspaceStep::Import;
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

    pub(crate) fn open_storage_path(&mut self, path: PathBuf, _cx: &mut Context<Self>) {
        let sender = self.background_event_sender.clone();
        std::thread::spawn(move || {
            let result = open_in_file_manager(&path).map_err(|error| format!("{error:#}"));
            let _ = sender.send_blocking(BackgroundEvent::StoragePathOpenFinished { path, result });
        });
    }

    pub(crate) fn open_update_download_folder(&mut self, cx: &mut Context<Self>) {
        let path = self.paths.cache_dir.join("updates");
        if let Err(error) = std::fs::create_dir_all(&path) {
            self.log_runtime_error(
                format!("failed to create update download folder: {error}"),
                cx,
            );
            self.toast(ToastKind::Error, error.to_string(), cx);
            return;
        }
        self.open_storage_path(path, cx);
    }
}

const GENERATION_TRANSCRIPT_EVENT_SLICE_BYTES: usize = 4 * 1024;
const GENERATION_TRANSCRIPT_BLOCK_TARGET_BYTES: usize = 16 * 1024;

enum GenerationTranscriptAppend {
    AppendedToBlock { index: usize },
    NewBlock { index: usize },
}

fn append_generation_transcript_chunk(
    transcript: &mut Vec<GenerationTranscriptBlock>,
    clip_index: Option<usize>,
    kind: GenerationTranscriptBlockKind,
    reasoning_summary: bool,
    chunk: &str,
) -> GenerationTranscriptAppend {
    if let Some(last_block) = transcript.last_mut() {
        if last_block.clip_index == clip_index
            && last_block.kind == kind
            && last_block.reasoning_summary == reasoning_summary
            && last_block.text.len() + chunk.len() <= GENERATION_TRANSCRIPT_BLOCK_TARGET_BYTES
        {
            last_block.text.push_str(chunk);
            return GenerationTranscriptAppend::AppendedToBlock {
                index: transcript.len() - 1,
            };
        }
    }
    transcript.push(GenerationTranscriptBlock {
        clip_index,
        kind,
        reasoning_summary,
        text: chunk.to_string(),
    });
    GenerationTranscriptAppend::NewBlock {
        index: transcript.len() - 1,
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

fn parse_custom_offset_milliseconds(input: &str) -> Option<i64> {
    let compact = input
        .trim()
        .chars()
        .filter(|character| !character.is_whitespace())
        .collect::<String>()
        .to_ascii_lowercase();
    if compact.is_empty() {
        return None;
    }
    let (sign, unsigned) = if let Some(unsigned) = compact.strip_prefix('-') {
        (-1.0, unsigned)
    } else {
        (1.0, compact.strip_prefix('+').unwrap_or(&compact))
    };
    if unsigned.is_empty() {
        return None;
    }
    let (value_text, multiplier) = if let Some(value) = unsigned.strip_suffix("ms") {
        (value, 1.0)
    } else if let Some(value) = unsigned.strip_suffix('s') {
        (value, 1000.0)
    } else {
        (unsigned, 1.0)
    };
    let value = value_text.parse::<f64>().ok()?;
    if !value.is_finite() || value.abs() > 86_400_000.0 {
        return None;
    }
    Some((sign * value * multiplier).round() as i64)
}

fn song_line_count(song: &lyrics_core::song_queue::SongQueueItem) -> usize {
    editable_lyrics(song)
        .map(|lyrics| lyrics.lines.len())
        .unwrap_or(0)
}

fn normalize_reference_lyrics_text(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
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
        if self.workspace_step != WorkspaceStep::Adjust {
            self.tap_to_sync_active = false;
        }
        if self.active_tab != AppTab::Settings && self.font_scale_drag_gesture.is_some() {
            self.font_scale_drag_gesture = None;
        }
        let theme = self.theme(window);
        let compact_top_bar = window.viewport_size().width < px(1050.0);
        let content = match self.active_tab {
            AppTab::Workspace => self.workspace_view(theme, window, cx),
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
                let playback_shortcut_context = this.active_tab == AppTab::Workspace
                    && this.workspace_step == WorkspaceStep::Adjust;
                let tap_to_sync_key_pressed = event.keystroke.key == "t"
                    || (event.keystroke.key == "enter" && this.tap_to_sync_active);
                if tap_to_sync_key_pressed
                    && playback_shortcut_context
                    && !event.keystroke.modifiers.modified()
                    && !event.is_held
                    && !this.text_input_focused(window, cx)
                {
                    this.stamp_tap_to_sync_line(cx);
                    cx.stop_propagation();
                } else if event.keystroke.key == "space"
                    && playback_shortcut_context
                    && !event.keystroke.modifiers.modified()
                    && !event.is_held
                    && !this.text_input_focused(window, cx)
                {
                    this.toggle_playback(cx);
                    cx.stop_propagation();
                } else if matches!(event.keystroke.key.as_str(), "left" | "right")
                    && playback_shortcut_context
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
                    if this.font_scale_drag_gesture.is_some() {
                        this.cancel_font_scale_drag(cx);
                        cx.stop_propagation();
                    } else if this.language_hint_picker_open {
                        this.language_hint_picker_open = false;
                        cx.stop_propagation();
                        cx.notify();
                    } else if this.activity_popover_open {
                        this.activity_popover_open = false;
                        cx.stop_propagation();
                        cx.notify();
                    } else if this.refinement_drawer_open {
                        this.refinement_drawer_open = false;
                        cx.stop_propagation();
                        cx.notify();
                    } else if this.tap_to_sync_active {
                        this.tap_to_sync_active = false;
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
            .on_action(cx.listener(|this, _: &AddSongs, _, cx| {
                this.active_tab = AppTab::Workspace;
                this.workspace_step = WorkspaceStep::Import;
                this.open_file_picker(cx);
            }))
            .on_action(cx.listener(|this, _: &GenerateAllLyrics, _, cx| {
                this.active_tab = AppTab::Workspace;
                this.workspace_step = WorkspaceStep::Generate;
                this.start_batch_generation(cx);
            }))
            .on_action(cx.listener(|this, _: &CancelBatch, _, cx| {
                this.batch_runner.cancel_batch();
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &UndoLyricChange, window, cx| {
                if this.active_tab == AppTab::Workspace
                    && this.workspace_step == WorkspaceStep::Adjust
                    && !this.text_input_focused(window, cx)
                {
                    this.undo_lyric_change(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &RedoLyricChange, window, cx| {
                if this.active_tab == AppTab::Workspace
                    && this.workspace_step == WorkspaceStep::Adjust
                    && !this.text_input_focused(window, cx)
                {
                    this.redo_lyric_change(cx);
                }
            }))
            .drag_over::<ExternalPaths>(move |style, _, _, _| style.bg(theme.accent_subtle))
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
            .children(self.activity_popover(theme, cx))
            .children(self.toast_overlay(theme, cx))
    }
}
